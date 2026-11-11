use crate::locale::tr;
use std::{
    sync::Arc,
    time::{Duration, Instant},
};

use anyhow::{ensure, Context, Result};
use reqwest::{Client, RequestBuilder};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use serde_json::json;
use tokio::sync::Mutex;
use url::{Host, Url};

use crate::{Message, ProxyMode, ProxySettings};
use crate::proxy::ProxyEndpoint;

pub const PAGE_SIZE: usize = 50;
const DEFAULT_API: &str = "https://postlineapi.tesutoidclub.ru";

pub struct Config {
    api: Url,
    gateway: Url,
    proxy: ProxySettings,
}

impl Config {
    pub fn from_env() -> Result<Self> {
        let api = endpoint(
            &std::env::var("POSTLINE_API_BASE_URL").unwrap_or_else(|_| DEFAULT_API.into()),
            "https",
            "http",
        )
        .context("POSTLINE_API_BASE_URL")?;
        let gateway_base = match std::env::var("POSTLINE_WS_BASE_URL") {
            Ok(value) => endpoint(&value, "wss", "ws").context("POSTLINE_WS_BASE_URL")?,
            Err(_) => {
                let mut url = api.clone();
                let scheme = if api.scheme() == "https" { "wss" } else { "ws" };
                url.set_scheme(scheme)
                    .expect("HTTP and WS are compatible URL schemes");
                url
            }
        };
        let mut gateway = append(&gateway_base, &["gateway"]);
        gateway.query_pairs_mut().append_pair("subscribe", "none");
        Ok(Self { api, gateway, proxy: ProxySettings::default() })
    }
}

impl Config {
    pub fn with_proxy(mut self, proxy: ProxySettings) -> Self {
        self.proxy = proxy;
        self
    }
}

fn endpoint(value: &str, secure: &str, insecure: &str) -> Result<Url> {
    let url = Url::parse(value).context(tr("errors.api.invalid_address"))?;
    let loopback = match url.host() {
        Some(Host::Domain(host)) => host.eq_ignore_ascii_case("localhost"),
        Some(Host::Ipv4(ip)) => ip.is_loopback(),
        Some(Host::Ipv6(ip)) => ip.is_loopback(),
        None => false,
    };
    ensure!(
        url.host().is_some()
            && (url.scheme() == secure || (url.scheme() == insecure && loopback))
            && url.username().is_empty()
            && url.password().is_none()
            && url.query().is_none()
            && url.fragment().is_none(),
        crate::tf!(
            "errors.api.endpoint_requirements",
            secure = secure,
            insecure = insecure
        )
    );
    Ok(url)
}

fn append(base: &Url, parts: &[&str]) -> Url {
    let mut url = base.clone();
    url.path_segments_mut()
        .expect("endpoint supports path segments")
        .pop_if_empty()
        .extend(parts.iter().copied());
    url
}

#[derive(Clone)]
pub struct Api {
    client: Client,
    base: Url,
    pub(crate) gateway: Url,
    pub(crate) proxy: Option<ProxyEndpoint>,
}

#[derive(Clone)]
pub struct Session {
    pub user: User,
    pub details: SessionDetails,
    refresh_token: Arc<str>,
    access: Arc<Mutex<AccessToken>>,
}

struct AccessToken {
    value: String,
    renew_at: Instant,
}

impl Session {
    pub fn refresh_token(&self) -> &str {
        &self.refresh_token
    }
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionDetails {
    pub id: String,
    pub user_agent: Option<String>,
    pub ip: Option<String>,
    pub created_at: i64,
    pub last_used_at: i64,
    pub expires_at: i64,
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountInfo {
    pub id: String,
    pub username: String,
    #[serde(default)]
    pub created_at: i64,
    #[serde(default)]
    pub discriminator: String,
    #[serde(default)]
    pub email: Option<String>,
    #[serde(default)]
    pub email_verified: bool,
    #[serde(default)]
    pub last_username_change_at: Option<i64>,
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct User {
    pub id: String,
    pub username: String,
    pub global_name: Option<String>,
    pub avatar_url: Option<String>,
}

impl User {
    pub fn label(&self) -> &str {
        self.global_name.as_deref().unwrap_or(&self.username)
    }
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountBadge {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub icon: String,
    #[serde(default)]
    pub background_color: Option<String>,
    #[serde(default)]
    pub icon_color: Option<String>,
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Profile {
    #[serde(alias = "userId")]
    pub id: Option<String>,
    pub username: String,
    #[serde(alias = "displayName")]
    pub global_name: Option<String>,
    pub discriminator: Option<String>,
    #[serde(default)]
    pub badges: Vec<AccountBadge>,
    pub online: Option<bool>,
    pub status: Option<String>,
    pub avatar_url: Option<String>,
    pub banner_url: Option<String>,
    pub accent_color: Option<String>,
    pub bio: Option<String>,
    pub created_at: Option<i64>,
}

#[derive(Deserialize)]
struct ProfileReply {
    user: Profile,
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Relationship {
    pub user_id: String,
    pub username: String,
    pub discriminator: String,
    pub display_name: Option<String>,
    pub status: String,
    pub relationship_type: RelationshipType,
    pub avatar_url: Option<String>,
}

impl Relationship {
    pub fn label(&self) -> &str {
        self.display_name.as_deref().unwrap_or(&self.username)
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RelationshipType {
    Friend,
    PendingSent,
    PendingReceived,
    #[serde(other)]
    Unknown,
}

// PostgreSQL COUNT(*) is int8, which node-postgres serializes as a string.
// Other API implementations may send a JSON integer instead.
fn deserialize_unread_count<'de, D>(deserializer: D) -> std::result::Result<u64, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let raw = serde_json::Value::deserialize(deserializer)?;
    match raw {
        serde_json::Value::Number(value) => value
            .as_u64()
            .ok_or_else(|| serde::de::Error::custom(tr("errors.api.invalid_unread_count"))),
        serde_json::Value::String(value) => value.parse::<u64>().map_err(serde::de::Error::custom),
        serde_json::Value::Null => Ok(0),
        _ => Err(serde::de::Error::custom(tr(
            "errors.api.invalid_unread_count",
        ))),
    }
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DirectMessage {
    pub id: String,
    #[serde(default)]
    pub pinned: bool,
    #[serde(default)]
    pub archived: bool,
    #[serde(default)]
    pub folder_id: Option<String>,
    #[serde(default)]
    pub is_group: bool,
    pub owner_id: Option<String>,
    pub name: Option<String>,
    #[serde(default)]
    pub recipients: Vec<Recipient>,
    pub recipient_id: Option<String>,
    pub recipient_username: Option<String>,
    pub recipient_display_name: Option<String>,
    pub recipient_avatar_url: Option<String>,
    #[serde(default)]
    pub last_read_message_id: Option<String>,
    #[serde(default, deserialize_with = "deserialize_unread_count")]
    pub unread_count: u64,
    // Preview is supplied by /me/dms. Older servers may omit these fields.
    #[serde(default)]
    pub last_message_content: Option<String>,
    #[serde(default)]
    pub last_message_author_id: Option<String>,
    #[serde(default)]
    pub last_message_kind: Option<String>,
    #[serde(default)]
    pub last_message_at: Option<i64>,
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DmFolder {
    pub id: String,
    pub name: String,
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DmPreferences {
    pub pinned: bool,
    pub archived: bool,
    pub folder_id: Option<String>,
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Recipient {
    pub avatar_url: Option<String>,
    pub id: String,
    pub username: String,
    pub display_name: Option<String>,
}

impl DirectMessage {
    pub fn channel(&self) -> Channel {
        let name = self
            .name
            .clone()
            .or_else(|| {
                (!self.recipients.is_empty()).then(|| {
                    self.recipients
                        .iter()
                        .map(Recipient::label)
                        .collect::<Vec<_>>()
                        .join(", ")
                })
            })
            .or_else(|| self.recipient_display_name.clone())
            .or_else(|| self.recipient_username.clone())
            .unwrap_or_else(|| tr("common.conversation").into());
        Channel {
            id: self.id.clone(),
            name,
            icon: None,
            topic: None,
            can_create_embeds: true,
            kind: "text".into(),
            room: None,
            linked_text_channel_id: None,
            category_id: None,
            position: 0,
            is_private: false,
            last_read_message_id: self.last_read_message_id.clone(),
            unread_count: self.unread_count,
        }
    }
}

impl Recipient {
    pub fn label(&self) -> &str {
        self.display_name.as_deref().unwrap_or(&self.username)
    }
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Server {
    pub id: String,
    pub name: String,
    pub owner_id: Option<String>,
    pub icon: Option<String>,
    pub banner_url: Option<String>,
}

#[derive(Clone, Copy, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ServerAccess {
    pub manage_server: bool,
    pub create_invites: bool,
    pub manage_invites: bool,
    pub manage_channels: bool,
    pub manage_roles: bool,
}

#[derive(Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ServerPatch {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub icon: Option<Option<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub banner_url: Option<Option<String>>,
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Channel {
    pub id: String,
    pub name: String,
    pub icon: Option<String>,
    pub topic: Option<String>,
    #[serde(rename = "type")]
    kind: String,
    #[serde(default)]
    pub room: Option<String>,
    #[serde(default)]
    pub linked_text_channel_id: Option<String>,
    pub category_id: Option<String>,
    #[serde(default)]
    pub position: i32,
    #[serde(default)]
    pub is_private: bool,
    #[serde(default)]
    pub can_create_embeds: bool,
    #[serde(default)]
    pub last_read_message_id: Option<String>,
    #[serde(default, deserialize_with = "deserialize_unread_count")]
    pub unread_count: u64,
}

impl Channel {
    pub fn is_voice(&self) -> bool {
        self.kind == "voice" && self.room.as_ref().is_some_and(|room| !room.is_empty())
    }
}

#[derive(Clone, Deserialize)]
pub struct VoiceStatus {
    pub enabled: bool,
}

#[derive(Clone, Deserialize)]
pub struct VoiceJoin {
    pub url: String,
    pub token: String,
    pub room: String,
}

#[derive(Clone, Deserialize)]
pub struct VoiceParticipant {
    pub identity: String,
    pub name: String,
}

#[derive(Deserialize)]
struct VoiceParticipantList {
    items: Vec<VoiceParticipant>,
}

#[derive(Clone, Deserialize)]
pub struct Category {
    pub id: String,
    pub name: String,
    pub position: i32,
}

/// Only channel types exposed by the current create-channel dialog.
/// The existing channel type is intentionally not editable.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChannelKind {
    Text,
    Voice,
}

impl ChannelKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Text => "text",
            Self::Voice => "voice",
        }
    }
}

pub struct ChannelDraft<'a> {
    pub name: &'a str,
    pub kind: ChannelKind,
    pub icon: Option<&'a str>,
    pub topic: Option<&'a str>,
    pub category: Option<&'a str>,
    pub private: bool,
    pub visible_roles: &'a [String],
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Role {
    pub id: String,
    pub name: String,
    pub color: Option<String>,
    #[serde(default)]
    pub position: i32,
    #[serde(default)]
    pub is_managed: bool,
    pub can_assign: Option<bool>,
    #[serde(default)]
    pub permissions: serde_json::Map<String, serde_json::Value>,
}

impl Role {
    pub fn has_permission(&self, key: &str) -> bool {
        self.permissions
            .get(key)
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false)
    }
}

#[derive(Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RolePatch {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub color: Option<Option<String>>,
    #[serde(skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub permission_changes: std::collections::BTreeMap<String, bool>,
}

impl RolePatch {
    pub fn is_empty(&self) -> bool {
        self.name.is_none() && self.color.is_none() && self.permission_changes.is_empty()
    }
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChannelOverwrite {
    pub target_type: String,
    pub target_id: String,
    pub allow: serde_json::Map<String, serde_json::Value>,
    pub deny: serde_json::Map<String, serde_json::Value>,
}

#[derive(Deserialize)]
pub struct History {
    pub items: Vec<Message>,
}

#[derive(Clone, Default)]
pub struct SearchFilters {
    pub query: String,
    pub author: String,
    pub channel_name: String,
    pub server_name: String,
    pub server_id: String,
    pub channel_id: String,
    pub from_date: String,
    pub to_date: String,
    pub exact: bool,
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchHit {
    pub message: crate::Message,
    pub author_name: String,
    pub channel_name: String,
    pub server_id: Option<String>,
    pub server_name: Option<String>,
    pub is_dm: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchPage {
    pub items: Vec<SearchHit>,
    pub next_before_id: Option<String>,
}

#[derive(Deserialize)]
struct Items<T> {
    items: Vec<T>,
}

#[derive(Deserialize)]
struct Item<T> {
    item: T,
}

#[derive(Deserialize)]
struct Invite {
    code: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct LoginReply {
    user: User,
    token: String,
    expires_in: u64,
    refresh_token: Option<String>,
    session: SessionDetails,
}

#[derive(Deserialize)]
struct SessionsReply {
    sessions: Vec<SessionDetails>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Registration {
    pub verification_required: bool,
    pub email_sent: bool,
}

impl LoginReply {
    fn into_session(self, refresh_token: String, requested_at: Instant) -> Session {
        let renew_at = self.renew_at(requested_at);
        Session {
            user: self.user,
            details: self.session,
            refresh_token: refresh_token.into(),
            access: Arc::new(Mutex::new(AccessToken {
                value: self.token,
                renew_at,
            })),
        }
    }

    fn renew_at(&self, requested_at: Instant) -> Instant {
        let early = (self.expires_in / 5).clamp(1, 30);
        requested_at + Duration::from_secs(self.expires_in.saturating_sub(early).max(1))
    }
}

#[derive(Debug)]
struct ApiError {
    status: reqwest::StatusCode,
    code: Option<String>,
}

impl std::fmt::Display for ApiError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "HTTP {}", self.status.as_u16())?;
        if let Some(code) = &self.code {
            let message = match code.as_str() {
                "embed_permission_required" => {
                    tr("errors.api.you_do_not_have_permission_to_create_embeds")
                }
                "empty_message" => tr("errors.api.add_text_or_a_card"),
                value if value.starts_with("invalid_embeds:") => {
                    tr("errors.api.check_the_embed_fields_and_text_limits")
                }
                _ => crate::locale::translated_error(code).unwrap_or(code),
            };
            write!(formatter, " — {message}")?;
        }
        Ok(())
    }
}

impl std::error::Error for ApiError {}

pub fn auth_error_code(error: &anyhow::Error) -> Option<&str> {
    error.downcast_ref::<ApiError>()?.code.as_deref()
}

pub fn is_unauthorized(error: &anyhow::Error) -> bool {
    error
        .downcast_ref::<ApiError>()
        .is_some_and(|error| error.status == reqwest::StatusCode::UNAUTHORIZED)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Member {
    pub user_id: String,
    #[serde(default)]
    pub status: Option<String>,
    pub username: String,
    pub legacy_role: Option<String>,
    #[serde(default)]
    pub role_ids: Vec<String>,
    pub role_color: Option<String>,
    pub avatar_url: Option<String>,
    display_name: Option<String>,
    nickname: Option<String>,
}

impl Member {
    pub fn label(&self) -> &str {
        self.nickname
            .as_deref()
            .or(self.display_name.as_deref())
            .unwrap_or(&self.username)
    }
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ServerProfile {
    pub nickname: Option<String>,
    pub bio: Option<String>,
    pub joined_at: i64,
    #[serde(default)]
    pub role_ids: Vec<String>,
    pub legacy_role: Option<String>,
}

impl Api {
    pub fn new(config: Config) -> Result<Self> {
        let endpoint = config.proxy.endpoint(&config.gateway)?;
        let builder = Client::builder()
            .connect_timeout(Duration::from_secs(8))
            .timeout(Duration::from_secs(15))
            .redirect(reqwest::redirect::Policy::none());
        // Explicit direct mode must not inherit HTTP(S)_PROXY from the environment.
        let builder = match config.proxy.mode {
            ProxyMode::Direct => builder.no_proxy(),
            ProxyMode::System => builder,
            ProxyMode::Http | ProxyMode::Socks5 => builder.no_proxy()
                .proxy(endpoint.as_ref().expect("validated custom proxy").reqwest_proxy()?),
        };
        let client = builder.build()?;
        Ok(Self {
            client,
            base: config.api,
            gateway: config.gateway,
            proxy: endpoint,
        })
    }

    pub fn credential_key(&self) -> String {
        let mut base = self.base.clone();
        let path = format!("{}/", base.path().trim_end_matches('/'));
        base.set_path(&path);
        format!("Postline session · {base}")
    }

    pub async fn register(
        &self,
        email: &str,
        username: &str,
        password: &str,
    ) -> Result<Registration> {
        response(
            self.client
                .post(append(&self.base, &["auth", "register"]))
                .json(&json!({ "email": email, "username": username, "password": password })),
        )
        .await
    }

    pub async fn resend_verification(&self, email: &str) -> Result<()> {
        let _: serde_json::Value = response(
            self.client
                .post(append(&self.base, &["auth", "resend-verification"]))
                .json(&json!({ "email": email })),
        )
        .await?;
        Ok(())
    }

    pub async fn login(&self, email: &str, password: &str) -> Result<Session> {
        let requested_at = Instant::now();
        let mut reply: LoginReply = response(
            self.client
                .post(append(&self.base, &["auth", "login"]))
                .header(
                    reqwest::header::USER_AGENT,
                    format!("Postline Desktop ({})", std::env::consts::OS),
                )
                .json(&json!({ "email": email, "password": password })),
        )
        .await?;
        let refresh_token = reply
            .refresh_token
            .take()
            .context(tr("errors.api.the_server_did_not_issue_a_refresh_token"))?;
        Ok(reply.into_session(refresh_token, requested_at))
    }

    async fn refresh(&self, refresh_token: &str) -> Result<LoginReply> {
        response(
            self.client
                .post(append(&self.base, &["auth", "refresh"]))
                .json(&json!({ "refreshToken": refresh_token })),
        )
        .await
    }

    pub async fn restore_session(&self, refresh_token: String) -> Result<Session> {
        let requested_at = Instant::now();
        let reply = self.refresh(&refresh_token).await?;
        Ok(reply.into_session(refresh_token, requested_at))
    }

    pub(crate) async fn access_token(&self, session: &Session) -> Result<String> {
        let mut access = session.access.lock().await;
        let now = Instant::now();
        if now >= access.renew_at {
            let reply = self.refresh(session.refresh_token()).await?;
            access.renew_at = reply.renew_at(now);
            access.value = reply.token;
        }
        Ok(access.value.clone())
    }

    pub async fn logout(&self, session: &Session) -> Result<()> {
        let _: serde_json::Value = response(
            self.client
                .post(append(&self.base, &["auth", "logout"]))
                .json(&json!({ "refreshToken": session.refresh_token() })),
        )
        .await?;
        Ok(())
    }

    /// Account credentials and username cooldown; read from the server, never from local cache.
    pub async fn account_info(&self, session: &Session) -> Result<AccountInfo> {
        response(self.get(session, &["me"]).await?).await
    }

    /// The discriminator is intentionally not exposed as a client-editable field.
    pub async fn update_account_credentials(
        &self,
        session: &Session,
        patch: serde_json::Value,
    ) -> Result<AccountInfo> {
        #[derive(Deserialize)]
        struct Reply { user: AccountInfo }
        let reply: Reply = response(
            self.client.patch(append(&self.base, &["me"]))
                .bearer_auth(self.access_token(session).await?)
                .json(&patch)
        ).await?;
        Ok(reply.user)
    }

    /// Changing the password revokes all sessions, including the current session.
    pub async fn change_account_password(
        &self, session: &Session, old: &str, new: &str,
    ) -> Result<()> {
        let _: serde_json::Value = response(
            self.client.patch(append(&self.base, &["me", "password"]))
                .bearer_auth(self.access_token(session).await?)
                .json(&json!({"oldPassword": old, "newPassword": new}))
        ).await?;
        Ok(())
    }

    pub async fn sessions(&self, session: &Session) -> Result<Vec<SessionDetails>> {
        let reply: SessionsReply = response(self.get(session, &["me", "sessions"]).await?).await?;
        Ok(reply.sessions)
    }

    pub async fn revoke_session(&self, session: &Session, id: &str) -> Result<()> {
        let _: serde_json::Value = response(
            self.client
                .delete(append(&self.base, &["me", "sessions", id]))
                .bearer_auth(self.access_token(session).await?),
        )
        .await?;
        Ok(())
    }

    /// User-wide preference. Not tied to an active channel or server.
    pub async fn my_presence(&self, session: &Session) -> Result<String> {
        #[derive(Deserialize)]
        struct MeStatus {
            status: String,
        }
        let me: MeStatus = response(self.get(session, &["me"]).await?).await?;
        Ok(me.status)
    }

    pub async fn set_presence(&self, session: &Session, status: &str) -> Result<String> {
        let body = self
            .write_layout(
                session,
                reqwest::Method::PATCH,
                &["me"],
                json!({ "status": status }),
            )
            .await?;
        Ok(body["user"]["status"]
            .as_str()
            .context(tr("errors.api.status_not_returned"))?
            .to_owned())
    }

    pub async fn profile(&self, session: &Session, user_id: &str) -> Result<Profile> {
        let reply: ProfileReply = response(self.get(session, &["users", user_id]).await?).await?;
        Ok(reply.user)
    }

    pub async fn update_profile(
        &self,
        session: &Session,
        name: &str,
        bio: &str,
    ) -> Result<Profile> {
        let result = self
            .write_layout(
                session,
                reqwest::Method::PATCH,
                &["me", "profile"],
                json!({ "displayName": name, "bio": bio }),
            )
            .await?;
        Ok(serde_json::from_value(result["profile"].clone())?)
    }

    pub async fn server_profile(
        &self,
        session: &Session,
        server: &str,
        user: &str,
    ) -> Result<ServerProfile> {
        let reply: Item<ServerProfile> = response(
            self.get(session, &["servers", server, "members", user, "profile"])
                .await?,
        )
        .await?;
        Ok(reply.item)
    }

    pub async fn update_server_profile(
        &self,
        session: &Session,
        server: &str,
        nickname: &str,
        bio: &str,
    ) -> Result<ServerProfile> {
        let result = self
            .write_layout(
                session,
                reqwest::Method::PATCH,
                &["servers", server, "members", &session.user.id, "profile"],
                json!({ "nickname": nickname, "bio": bio }),
            )
            .await?;
        Ok(serde_json::from_value::<Item<ServerProfile>>(result)?.item)
    }

    // Measure token lookup / refresh separately from HTTP (including the
    // access-token mutex, which can serialize three concurrent Home calls).
    async fn home_get(
        &self,
        session: &Session,
        path: &[&str],
        label: &'static str,
    ) -> Result<RequestBuilder> {
        let started = Instant::now();
        let request = self.get(session, path).await;
        if std::env::var_os("POSTLINE_PERF_DEBUG").is_some() {
            eprintln!("[Postline][Perf] Home auth {label}: {:?}", started.elapsed());
        }
        request
    }

    pub async fn friends(&self, session: &Session) -> Result<Vec<Relationship>> {
        let data: Items<Relationship> =
            response_home(self.home_get(session, &["me", "friends"], "friends").await?, "friends").await?;
        Ok(data.items)
    }

    pub async fn direct_messages(&self, session: &Session) -> Result<Vec<DirectMessage>> {
        let data: Items<DirectMessage> =
            response_home(self.home_get(session, &["me", "dms"], "dms").await?, "dms").await?;
        Ok(data.items)
    }

    pub async fn dm_folders(&self, session: &Session) -> Result<Vec<DmFolder>> {
        let data: Items<DmFolder> =
            response_home(self.home_get(session, &["me", "dm-folders"], "folders").await?, "folders").await?;
        Ok(data.items)
    }

    pub async fn create_dm_folder(&self, session: &Session, name: &str) -> Result<DmFolder> {
        let data: Item<DmFolder> = response(
            self.client
                .post(append(&self.base, &["me", "dm-folders"]))
                .bearer_auth(self.access_token(session).await?)
                .json(&json!({"name": name})),
        )
        .await?;
        Ok(data.item)
    }

    pub async fn rename_dm_folder(
        &self,
        session: &Session,
        id: &str,
        name: &str,
    ) -> Result<DmFolder> {
        let data: Item<DmFolder> = response(
            self.client
                .patch(append(&self.base, &["me", "dm-folders", id]))
                .bearer_auth(self.access_token(session).await?)
                .json(&json!({"name": name})),
        )
        .await?;
        Ok(data.item)
    }

    pub async fn delete_dm_folder(&self, session: &Session, id: &str) -> Result<()> {
        let _: serde_json::Value = response(
            self.client
                .delete(append(&self.base, &["me", "dm-folders", id]))
                .bearer_auth(self.access_token(session).await?),
        )
        .await?;
        Ok(())
    }

    pub async fn update_dm_preferences(
        &self,
        session: &Session,
        channel_id: &str,
        patch: serde_json::Value,
    ) -> Result<DmPreferences> {
        let reply: Item<DmPreferences> = response(
            self.client
                .patch(append(
                    &self.base,
                    &["me", "dms", channel_id, "preferences"],
                ))
                .bearer_auth(self.access_token(session).await?)
                .json(&patch),
        )
        .await?;
        Ok(reply.item)
    }

    pub async fn request_friend(
        &self,
        session: &Session,
        username: &str,
        tag: &str,
    ) -> Result<bool> {
        #[derive(Deserialize)]
        struct Reply {
            accepted: bool,
        }
        let profile: ProfileReply = response(
            self.get(session, &["users", "by-tag", username, tag])
                .await?,
        )
        .await?;
        let id = profile
            .user
            .id
            .context(tr("errors.api.the_server_did_not_return_a_user_id"))?;
        ensure!(
            id != session.user.id,
            tr("errors.api.you_cannot_add_yourself")
        );
        let reply: Reply = response(
            self.client
                .post(append(&self.base, &["me", "friends"]))
                .bearer_auth(self.access_token(session).await?)
                .json(&json!({ "userId": id })),
        )
        .await?;
        Ok(reply.accepted)
    }

    pub async fn accept_friend(&self, session: &Session, id: &str) -> Result<()> {
        let _: serde_json::Value = response(
            self.client
                .put(append(&self.base, &["me", "friends", id, "accept"]))
                .bearer_auth(self.access_token(session).await?),
        )
        .await?;
        Ok(())
    }

    pub async fn remove_friend_request(&self, session: &Session, id: &str) -> Result<()> {
        let _: serde_json::Value = response(
            self.client
                .delete(append(&self.base, &["me", "friends", id]))
                .bearer_auth(self.access_token(session).await?),
        )
        .await?;
        Ok(())
    }

    pub async fn open_dm(&self, session: &Session, id: &str) -> Result<DirectMessage> {
        let data: Item<DirectMessage> = response(
            self.client
                .post(append(&self.base, &["me", "dms"]))
                .bearer_auth(self.access_token(session).await?)
                .json(&json!({ "userId": id })),
        )
        .await?;
        Ok(data.item)
    }

    pub async fn servers(&self, session: &Session) -> Result<Vec<Server>> {
        let data: Items<Server> = response(self.get(session, &["servers"]).await?).await?;
        Ok(data.items)
    }

    pub async fn server_info(&self, session: &Session, id: &str) -> Result<Server> {
        let reply: Item<Server> = response(self.get(session, &["servers", id]).await?).await?;
        Ok(reply.item)
    }

    pub async fn server_access(&self, session: &Session, id: &str) -> Result<ServerAccess> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct MemberAccess {
            effective_permissions: ServerAccess,
        }
        let reply: Item<MemberAccess> =
            response(self.get(session, &["servers", id, "me"]).await?).await?;
        Ok(reply.item.effective_permissions)
    }

    pub async fn update_server(
        &self,
        session: &Session,
        id: &str,
        patch: &ServerPatch,
    ) -> Result<Server> {
        let reply: Item<Server> = response(
            self.client
                .patch(append(&self.base, &["servers", id]))
                .bearer_auth(self.access_token(session).await?)
                .json(patch),
        )
        .await?;
        Ok(reply.item)
    }

    pub fn media_url(&self, source: &str) -> Result<String> {
        let url = self.base.join(source)?;
        ensure!(
            url.username().is_empty()
                && url.password().is_none()
                && (url.scheme() == "https"
                    || (url.scheme() == "http" && url.origin() == self.base.origin())),
            tr("errors.api.invalid_image_url")
        );
        Ok(url.into())
    }
    pub async fn upload_attachment(
        &self,
        session: &Session,
        channel: &str,
        name: String,
        mime: &str,
        bytes: Vec<u8>,
    ) -> Result<crate::Media> {
        ensure!(
            !bytes.is_empty() && bytes.len() as u64 <= crate::ATTACHMENT_LIMIT,
            tr("attachments.file_size_limit")
        );
        // Pass the real filename in the multipart Content-Disposition header. The
        // server must store this metadata independently of its collision-proof ID.
        let upload_name: String = name
            .rsplit(['/', '\\'])
            .next()
            .unwrap_or("file")
            .chars()
            .filter(|c| !c.is_control())
            .take(255)
            .collect();
        ensure!(!upload_name.is_empty(), tr("attachments.file_size_limit"));
        let part = reqwest::multipart::Part::bytes(bytes)
            .file_name(upload_name.clone())
            .mime_str(mime)?;
        #[derive(Deserialize)]
        struct Uploaded {
            media: crate::Media,
        }
        let mut result: Uploaded = response(
            self.client
                .post(append(&self.base, &["channels", channel, "upload"]))
                .bearer_auth(self.access_token(session).await?)
                .multipart(reqwest::multipart::Form::new().part("file", part)),
        )
        .await?;
        ensure!(
            result.media.rel.starts_with("/uploads/")
                && !result.media.rel.split('/').any(|part| part == ".."),
            tr("errors.api.invalid_image_url")
        );
        // Old servers may omit originalName. Preserve the selected name locally
        // without replacing metadata supplied by updated servers.
        if result.media.original_name.is_empty() {
            result.media.original_name = upload_name;
        }
        Ok(result.media)
    }
    pub async fn upload_artwork(
        &self,
        session: &Session,
        kind: &str,
        bytes: Vec<u8>,
        gif: bool,
    ) -> Result<String> {
        let (path, field, result) = match kind {
            "avatar" => (vec!["me", "avatar"], "avatar", "avatarUrl"),
            "banner" => (vec!["me", "banner"], "banner", "bannerUrl"),
            _ => (vec!["upload"], "file", "rel"),
        };
        let part = reqwest::multipart::Part::bytes(bytes)
            .file_name(if gif { "artwork.gif" } else { "artwork.png" })
            .mime_str(if gif { "image/gif" } else { "image/png" })?;
        let reply: serde_json::Value = response(
            self.client
                .post(append(&self.base, &path))
                .bearer_auth(self.access_token(session).await?)
                .multipart(reqwest::multipart::Form::new().part(field, part)),
        )
        .await?;
        let value = if field == "file" {
            &reply["media"][result]
        } else {
            &reply[result]
        };
        let url = value
            .as_str()
            .context(tr("errors.api.the_server_did_not_return_an_image_url"))?;
        ensure!(
            url.starts_with("/uploads/"),
            tr("errors.api.invalid_image_url")
        );
        Ok(url.to_owned())
    }

    pub async fn server_icon(&self, source: &str) -> Result<Vec<u8>> {
        // Animated server banners use the normal 15 MB attachment upload route.
        self.fetch_image(source, 16 * 1024 * 1024).await
    }
    pub async fn media_image(&self, source: &str) -> Result<Vec<u8>> {
        self.fetch_image(source, crate::ATTACHMENT_LIMIT as usize)
            .await
    }
    async fn fetch_image(&self, source: &str, max_bytes: usize) -> Result<Vec<u8>> {
        let url = self.base.join(source.trim())?;
        ensure!(
            (url.scheme() == "https" || url.origin() == self.base.origin())
                && url.username().is_empty()
                && url.password().is_none(),
            tr("errors.api.unsupported_image_url")
        );

        let mut reply = self.client.get(url).send().await?.error_for_status()?;
        ensure!(
            reply.content_length().unwrap_or(0) <= max_bytes as u64,
            tr("errors.api.the_image_is_too_large")
        );
        let mut bytes = Vec::new();
        while let Some(chunk) = reply.chunk().await? {
            ensure!(
                bytes.len() + chunk.len() <= max_bytes,
                tr("errors.api.the_image_is_too_large")
            );
            bytes.extend_from_slice(&chunk);
        }
        Ok(bytes)
    }

    pub async fn create_server(&self, session: &Session, name: &str) -> Result<Server> {
        let reply: Item<Server> = response(
            self.client
                .post(append(&self.base, &["servers"]))
                .bearer_auth(self.access_token(session).await?)
                .json(&json!({ "name": name })),
        )
        .await?;
        Ok(reply.item)
    }

    pub async fn join_server(&self, session: &Session, code: &str) -> Result<Server> {
        let reply: Item<Server> = response(
            self.client
                .post(append(&self.base, &["invites", code, "join"]))
                .bearer_auth(self.access_token(session).await?),
        )
        .await?;
        Ok(reply.item)
    }

    pub async fn create_invite(&self, session: &Session, server_id: &str) -> Result<String> {
        let reply: Item<Invite> = response(
            self.client
                .post(append(&self.base, &["servers", server_id, "invites"]))
                .bearer_auth(self.access_token(session).await?)
                .json(&json!({ "maxUses": 1 })),
        )
        .await?;
        Ok(reply.item.code)
    }

    pub async fn channels(&self, session: &Session, server_id: &str) -> Result<Vec<Channel>> {
        let data: Items<Channel> = response(
            self.get(session, &["servers", server_id, "channels"])
                .await?,
        )
        .await?;
        // Keep voice rooms as first-class channels. Their linked text channels
        // remain available for message history but are hidden by the sidebar.
        Ok(data.items.into_iter()
            .filter(|channel| channel.kind == "text" || channel.kind == "voice")
            .collect())
    }

    pub async fn categories(&self, session: &Session, server_id: &str) -> Result<Vec<Category>> {
        let reply: Items<Category> = response(
            self.get(session, &["servers", server_id, "categories"])
                .await?,
        )
        .await?;
        Ok(reply.items)
    }

    pub async fn server_roles(&self, session: &Session, server_id: &str) -> Result<Vec<Role>> {
        let reply: Items<Role> =
            response(self.get(session, &["servers", server_id, "roles"]).await?).await?;
        Ok(reply.items)
    }

    pub async fn channel_overwrites(
        &self,
        session: &Session,
        channel_id: &str,
    ) -> Result<Vec<ChannelOverwrite>> {
        let reply: Items<ChannelOverwrite> = response(
            self.get(session, &["channels", channel_id, "permissions"])
                .await?,
        )
        .await?;
        Ok(reply.items)
    }

    pub async fn change_channel_role_permission(
        &self,
        session: &Session,
        channel_id: &str,
        role_id: &str,
        permission: &str,
        state: &str,
    ) -> Result<()> {
        self.write_layout(
            session,
            reqwest::Method::PUT,
            &["channels", channel_id, "permissions", "role", role_id],
            json!({ "rolePermission": permission, "state": state }),
        )
        .await?;
        Ok(())
    }

    pub async fn set_channel_private(
        &self,
        session: &Session,
        id: &str,
        private: bool,
    ) -> Result<()> {
        self.write_layout(
            session,
            reqwest::Method::PATCH,
            &["channels", id],
            json!({ "isPrivate": private }),
        )
        .await?;
        Ok(())
    }

    pub async fn save_channel(
        &self,
        session: &Session,
        server_id: &str,
        original: Option<&Channel>,
        draft: ChannelDraft<'_>,
    ) -> Result<Channel> {
        let ChannelDraft {
            name,
            kind,
            icon,
            topic,
            category,
            private,
            visible_roles,
        } = draft;
        let (method, path) = match original {
            Some(channel) => (
                reqwest::Method::PATCH,
                vec!["channels", channel.id.as_str()],
            ),
            None => (
                reqwest::Method::POST,
                vec!["servers", server_id, "channels"],
            ),
        };
        let mut body = json!({ "name": name, "icon": icon, "topic": topic, "categoryId": category, "isPrivate": private });
        if original.is_none() {
            body["type"] = json!(kind.as_str());
        }
        if original.is_none() && private && kind == ChannelKind::Text {
            body["visibleRoleIds"] = json!(visible_roles);
        }
        if let Some(original) = original {
            let fields = body.as_object_mut().unwrap();
            if original.name == name {
                fields.remove("name");
            }
            if original.category_id.as_deref() == category {
                fields.remove("categoryId");
            }
            if original.is_private == private {
                fields.remove("isPrivate");
            }
            if original.icon.as_deref() == icon {
                fields.remove("icon");
            }
            if original.topic.as_deref() == topic {
                fields.remove("topic");
            }
            if fields.is_empty() {
                return Ok(original.clone());
            }
        }
        let reply: Item<Channel> =
            serde_json::from_value(self.write_layout(session, method, &path, body).await?)?;
        Ok(reply.item)
    }

    pub async fn move_layout_item(
        &self,
        session: &Session,
        server_id: &str,
        kind: &str,
        id: &str,
        category: Option<&str>,
        before: Option<&str>,
    ) -> Result<()> {
        self.write_layout(
            session,
            reqwest::Method::PATCH,
            &["servers", server_id, "channel-order"],
            json!({ "kind": kind, "id": id, "categoryId": category, "beforeId": before }),
        )
        .await?;
        Ok(())
    }

    pub async fn create_role(
        &self,
        session: &Session,
        server_id: &str,
        name: &str,
    ) -> Result<Role> {
        let result = self
            .write_layout(
                session,
                reqwest::Method::POST,
                &["servers", server_id, "roles"],
                json!({ "name": name }),
            )
            .await?;
        Ok(serde_json::from_value(result["role"].clone())?)
    }

    pub async fn update_role(
        &self,
        session: &Session,
        server: &str,
        role: &str,
        patch: &RolePatch,
    ) -> Result<Role> {
        let result = self
            .write_layout(
                session,
                reqwest::Method::PATCH,
                &["servers", server, "roles", role],
                serde_json::to_value(patch)?,
            )
            .await?;
        Ok(serde_json::from_value(result["role"].clone())?)
    }

    pub async fn reorder_roles(
        &self,
        session: &Session,
        server: &str,
        role_ids: &[String],
    ) -> Result<Vec<Role>> {
        self.write_layout(
            session,
            reqwest::Method::PUT,
            &["servers", server, "roles", "order"],
            json!({ "roleIds": role_ids }),
        )
        .await?;
        self.server_roles(session, server).await
    }

    pub async fn set_member_role(
        &self,
        session: &Session,
        server: &str,
        member: &str,
        role: &str,
        assigned: bool,
    ) -> Result<Vec<String>> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Reply {
            role_ids: Vec<String>,
        }
        let result = self
            .write_layout(
                session,
                reqwest::Method::PUT,
                &["servers", server, "members", member, "roles"],
                json!({ "roleId": role, "assigned": assigned }),
            )
            .await?;
        Ok(serde_json::from_value::<Reply>(result)?.role_ids)
    }

    pub async fn save_category(
        &self,
        session: &Session,
        server_id: &str,
        id: Option<&str>,
        name: &str,
        position: Option<i32>,
    ) -> Result<()> {
        let (method, path) = match id {
            Some(id) => (reqwest::Method::PATCH, vec!["categories", id]),
            None => (
                reqwest::Method::POST,
                vec!["servers", server_id, "categories"],
            ),
        };
        let mut body = json!({ "name": name });
        if let Some(position) = position {
            body["position"] = position.into();
        }
        self.write_layout(session, method, &path, body).await?;
        Ok(())
    }

    pub async fn delete_layout_item(
        &self,
        session: &Session,
        category: bool,
        id: &str,
    ) -> Result<()> {
        self.write_layout(
            session,
            reqwest::Method::DELETE,
            &[if category { "categories" } else { "channels" }, id],
            serde_json::Value::Null,
        )
        .await?;
        Ok(())
    }

    async fn write_layout(
        &self,
        session: &Session,
        method: reqwest::Method,
        path: &[&str],
        body: serde_json::Value,
    ) -> Result<serde_json::Value> {
        let request = self
            .client
            .request(method, append(&self.base, path))
            .bearer_auth(self.access_token(session).await?);
        response(if body.is_null() {
            request
        } else {
            request.json(&body)
        })
        .await
    }

    pub async fn server_members(&self, session: &Session, server_id: &str) -> Result<Vec<Member>> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Page {
            items: Vec<Member>,
            next_cursor: Option<String>,
        }
        let mut members = Vec::new();
        let mut cursor = String::new();
        loop {
            let page: Page = response(
                self.get(session, &["servers", server_id, "members"])
                    .await?
                    .query(&[("limit", "500"), ("after", cursor.as_str())]),
            )
            .await?;
            members.extend(page.items);
            let Some(next) = page.next_cursor else {
                return Ok(members);
            };
            ensure!(
                !next.is_empty() && next != cursor,
                tr("errors.api.invalid_member_list_cursor")
            );
            cursor = next;
        }
    }

    pub async fn search_messages(
        &self,
        session: &Session,
        filters: &SearchFilters,
        before_id: Option<&str>,
    ) -> Result<SearchPage> {
        let mut request = self.get(session, &["messages", "search"]).await?.query(&[
            ("q", filters.query.as_str()),
            ("author", filters.author.as_str()),
            ("channelName", filters.channel_name.as_str()),
            ("serverName", filters.server_name.as_str()),
            ("serverId", filters.server_id.as_str()),
            ("channelId", filters.channel_id.as_str()),
            ("from", filters.from_date.as_str()),
            ("to", filters.to_date.as_str()),
            ("exact", if filters.exact { "true" } else { "false" }),
        ]);
        if let Some(cursor) = before_id {
            request = request.query(&[("beforeId", cursor)]);
        }
        response(request).await
    }

    pub async fn history(
        &self,
        session: &Session,
        channel_id: &str,
        before: Option<u64>,
    ) -> Result<History> {
        let mut request = self
            .get(session, &["channels", channel_id, "messages"])
            .await?
            .query(&[("limit", PAGE_SIZE)]);
        if let Some(before) = before {
            request = request.query(&[("beforeId", before)]);
        }
        response(request).await
    }

    /// Returns the acknowledged message (and its client nonce), including when
    /// this request replays an already-committed send after a lost HTTP response.
    pub async fn send(
        &self,
        session: &Session,
        channel_id: &str,
        content: &str,
        embeds: &[crate::Embed],
        reply_to: Option<u64>,
        client_nonce: &str,
        media: &[crate::Media],
    ) -> Result<crate::Message> {
        anyhow::ensure!(
            media.len() <= crate::ATTACHMENT_COUNT_LIMIT,
            "too_many_attachments"
        );
        #[derive(Deserialize)]
        struct Ack {
            item: crate::Message,
        }
        let ack: Ack = response(
            self.client
                .post(append(&self.base, &["channels", channel_id, "messages"]))
                .bearer_auth(self.access_token(session).await?)
                .json(&json!({
                    "content": content, "embeds": embeds,
                    "replyToId": reply_to.map(|id| id.to_string()),
                    "clientNonce": client_nonce,
                    "kind":media.first().map_or("text",crate::Media::kind),
                    "media":match media { [] => serde_json::Value::Null, [one] => serde_json::to_value(one)?, many => serde_json::to_value(many)? },
                })),
        )
        .await?;
        Ok(ack.item)
    }

    /// Check server-side voice availability before asking for a LiveKit token.
    pub async fn voice_status(&self, session: &Session) -> Result<VoiceStatus> {
        response(self.get(session, &["voice", "status"]).await?).await
    }

    /// Room names and permission checks remain server-authoritative.
    pub async fn join_voice(&self, session: &Session, channel_id: &str) -> Result<VoiceJoin> {
        response(
            self.client
                .post(append(&self.base, &["voice", "join"]))
                .bearer_auth(self.access_token(session).await?)
                .json(&json!({ "channelId": channel_id })),
        ).await
    }

    pub async fn voice_participants(&self, session: &Session, room: &str) -> Result<Vec<VoiceParticipant>> {
        let reply: VoiceParticipantList = response(
            self.get(session, &["voice", "rooms", room, "participants"]).await?,
        ).await?;
        Ok(reply.items)
    }

    /// Mark exactly the newest message the user has actually seen, never "latest".
    pub async fn mark_read(
        &self,
        session: &Session,
        channel_id: &str,
        message_id: u64,
    ) -> Result<()> {
        let _: serde_json::Value = response(
            self.client
                .put(append(&self.base, &["channels", channel_id, "read"]))
                .bearer_auth(self.access_token(session).await?)
                .json(&json!({ "messageId": message_id.to_string() })),
        )
        .await?;
        Ok(())
    }

    /// Load a page ending at the referenced message (for jump-to-original).
    pub async fn history_through(
        &self,
        session: &Session,
        channel_id: &str,
        message_id: u64,
    ) -> Result<History> {
        response(
            self.get(session, &["channels", channel_id, "messages"])
                .await?
                .query(&[
                    ("limit", PAGE_SIZE.to_string()),
                    ("beforeId", message_id.saturating_add(1).to_string()),
                ]),
        )
        .await
    }

    pub async fn edit_message(&self, session: &Session, id: u64, content: &str) -> Result<()> {
        let _: serde_json::Value = response(
            self.client
                .patch(append(&self.base, &["messages", &id.to_string()]))
                .bearer_auth(self.access_token(session).await?)
                .json(&json!({ "content": content })),
        )
        .await?;
        Ok(())
    }

    pub async fn edit_embeds(
        &self,
        session: &Session,
        id: u64,
        embeds: &[crate::Embed],
    ) -> Result<()> {
        let _: serde_json::Value = response(
            self.client
                .patch(append(&self.base, &["messages", &id.to_string()]))
                .bearer_auth(self.access_token(session).await?)
                .json(&json!({ "embeds": embeds })),
        )
        .await?;
        Ok(())
    }

    pub async fn delete_message(&self, session: &Session, id: u64) -> Result<()> {
        let _: serde_json::Value = response(
            self.client
                .delete(append(&self.base, &["messages", &id.to_string()]))
                .bearer_auth(self.access_token(session).await?),
        )
        .await?;
        Ok(())
    }

    async fn get(&self, session: &Session, parts: &[&str]) -> Result<RequestBuilder> {
        Ok(self
            .client
            .get(append(&self.base, parts))
            .bearer_auth(self.access_token(session).await?))
    }
}

async fn response<T: DeserializeOwned>(request: RequestBuilder) -> Result<T> {
    response_traced(request, None).await
}

// Only the three Home list endpoints are traced. Do not log URLs, headers,
// bearer tokens, response bodies or account identifiers.
async fn response_home<T: DeserializeOwned>(
    request: RequestBuilder,
    endpoint: &'static str,
) -> Result<T> {
    response_traced(request, Some(endpoint)).await
}

async fn response_traced<T: DeserializeOwned>(
    request: RequestBuilder,
    endpoint: Option<&'static str>,
) -> Result<T> {
    let tracing = endpoint.is_some() && std::env::var_os("POSTLINE_PERF_DEBUG").is_some();
    let started = Instant::now();
    let reply = request
        .send()
        .await
        .context(tr("errors.api.server_unavailable"))?;
    // send() completes when response headers arrive, not after downloading JSON.
    let headers_elapsed = started.elapsed();
    let status = reply.status();
    // Sent by the Postline server after the PostgreSQL query. The header is
    // optional to keep older server deployments compatible with this client.
    let server_timing = if tracing {
        reply.headers()
            .get("server-timing")
            .and_then(|value| value.to_str().ok())
            .map(str::to_owned)
    } else {
        None
    };
    if !status.is_success() {
        let payload = reply.json::<serde_json::Value>().await.unwrap_or_default();
        let code = payload.get("error").and_then(|value| {
            value
                .as_str()
                .or_else(|| value.get("code").and_then(|code| code.as_str()))
        });
        if tracing {
            eprintln!(
                "[Postline][Perf] Home HTTP {}: status={}, headers={:?}, body+decode={:?}, server_timing={:?}",
                endpoint.unwrap_or("?"), status.as_u16(), headers_elapsed,
                started.elapsed().saturating_sub(headers_elapsed), server_timing
            );
        }
        return Err(ApiError {
            status,
            code: code.map(str::to_owned),
        }
        .into());
    }
    let parsed = reply
        .json()
        .await
        .context(tr("errors.api.unexpected_server_response"));
    if tracing {
        eprintln!(
            "[Postline][Perf] Home HTTP {}: status={}, headers={:?}, body+decode={:?}, server_timing={:?}",
            endpoint.unwrap_or("?"), status.as_u16(), headers_elapsed,
            started.elapsed().saturating_sub(headers_elapsed), server_timing
        );
    }
    parsed
}

impl Api {
    pub async fn notifications(&self, session: &Session) -> Result<crate::NotificationPreferences> {
        #[derive(Deserialize)]
        struct Reply {
            notifications: crate::NotificationPreferences,
        }
        let reply: Reply = response(self.get(session, &["me", "notifications"]).await?).await?;
        Ok(reply.notifications)
    }
    pub async fn update_notifications(
        &self,
        session: &Session,
        scope: &str,
        target_id: Option<&str>,
        changes: serde_json::Value,
    ) -> Result<crate::NotificationPreferences> {
        #[derive(Deserialize)]
        struct Reply {
            notifications: crate::NotificationPreferences,
        }
        let reply: Reply = response(
            self.client
                .patch(append(&self.base, &["me", "notifications"]))
                .bearer_auth(self.access_token(session).await?)
                .json(&json!({"scope":scope,"targetId":target_id,"changes":changes})),
        )
        .await?;
        Ok(reply.notifications)
    }
}

impl Api {
    pub async fn inbox(
        &self,
        session: &Session,
        mentions: bool,
        before: Option<&str>,
    ) -> Result<crate::InboxPage> {
        let mut request = self.get(session, &["me", "inbox"]).await?.query(&[
            ("filter", if mentions { "mentions" } else { "unread" }),
            ("limit", "30"),
        ]);
        if let Some(before) = before {
            request = request.query(&[("beforeId", before)]);
        }
        response(request).await
    }
}

#[cfg(test)]
mod attachment_tests {
    use super::*;
    #[tokio::test(flavor = "current_thread")]
    async fn uploaded_file_and_batch_retries_keep_identical_media_and_nonce() {
        use std::{
            io::{Read, Write},
            net::TcpListener,
        };
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let mut posts = vec![];
            for (index, stream) in listener.incoming().take(5).enumerate() {
                let mut stream = stream.unwrap();
                let mut data = vec![];
                let mut chunk = [0; 4096];
                let header_end = loop {
                    let n = stream.read(&mut chunk).unwrap();
                    assert!(n > 0);
                    data.extend_from_slice(&chunk[..n]);
                    if let Some(position) = data.windows(4).position(|bytes| bytes == b"\r\n\r\n") {
                        break position + 4;
                    }
                };
                let headers = String::from_utf8_lossy(&data[..header_end]);
                let length = headers
                    .lines()
                    .find_map(|line| {
                        line.to_lowercase()
                            .strip_prefix("content-length:")
                            .and_then(|value| value.trim().parse::<usize>().ok())
                    })
                    .unwrap();
                while data.len() < header_end + length {
                    let n = stream.read(&mut chunk).unwrap();
                    assert!(n > 0);
                    data.extend_from_slice(&chunk[..n]);
                }
                let body = if index == 0 {
                    assert!(String::from_utf8_lossy(&data[..header_end])
                        .starts_with("POST /channels/c/upload "));
                    let multipart = String::from_utf8_lossy(&data[header_end..]);
                    assert!(multipart.contains("filename=\"写真.txt\""));
                    assert!(multipart.contains("\r\n\r\nhello\r\n"));
                    json!({"media":{"rel":"/uploads/media/file.bin","filename":"file.bin","mime":"application/octet-stream","size":5}})
                } else {
                    let request: serde_json::Value =
                        serde_json::from_slice(&data[header_end..header_end + length]).unwrap();
                    posts.push(request.clone());
                    json!({"item":{"id":"42","channelId":"c","authorId":"u","content":request["content"],"kind":request["kind"],"media":request["media"],"clientNonce":request["clientNonce"]}})
                };
                let body = body.to_string();
                write!(stream,"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",body.len(),body).unwrap();
            }
            assert_eq!(posts[0], posts[1]);
            assert_eq!(posts[0]["kind"], "file");
            assert_eq!(posts[0]["media"]["originalName"], "写真.txt");
            assert_eq!(posts[2], posts[3]);
            assert_eq!(posts[2]["media"].as_array().unwrap().len(), 10);
            assert_eq!(posts[2]["media"][0]["spoiler"], true);
            assert_eq!(posts[2]["media"][9]["originalName"], "9.txt");
        });
        let api = Api::new(Config {
            api: format!("http://{address}/").parse().unwrap(),
            gateway: format!("ws://{address}/").parse().unwrap(),
        })
        .unwrap();
        let session = Session {
            user: serde_json::from_value(json!({"id":"u","username":"test"})).unwrap(),
            details: serde_json::from_value(
                json!({"id":"s","createdAt":0,"lastUsedAt":0,"expiresAt":4102444800000i64}),
            )
            .unwrap(),
            refresh_token: "fixture".into(),
            access: Arc::new(Mutex::new(AccessToken {
                value: "fixture".into(),
                renew_at: Instant::now() + Duration::from_secs(60),
            })),
        };
        let media = api
            .upload_attachment(
                &session,
                "c",
                "写真.txt".into(),
                "application/octet-stream",
                b"hello".to_vec(),
            )
            .await
            .unwrap();
        assert_eq!(media.source(), "/uploads/media/file.bin");
        for _ in 0..2 {
            let ack = api
                .send(
                    &session,
                    "c",
                    "Caption",
                    &[],
                    None,
                    "same_nonce",
                    std::slice::from_ref(&media),
                )
                .await
                .unwrap();
            assert_eq!(ack.media, vec![media.clone()]);
        }
        let batch: Vec<_> = (0..10)
            .map(|i| crate::Media {
                original_name: format!("{i}.txt"),
                spoiler: i % 2 == 0,
                ..media.clone()
            })
            .collect();
        for _ in 0..2 {
            let ack = api
                .send(&session, "c", "Caption", &[], None, "batch_nonce", &batch)
                .await
                .unwrap();
            assert_eq!(ack.media, batch);
        }
        let too_many = vec![media.clone(); 11];
        assert!(api
            .send(&session, "c", "", &[], None, "over_limit", &too_many)
            .await
            .is_err());
        server.join().unwrap();
        assert!(api.media_url("javascript:alert(1)").is_err());
        assert!(api
            .media_url("https://user:password@example.test/file")
            .is_err());
        assert_eq!(
            api.media_url("/uploads/file.bin").unwrap(),
            format!("http://{address}/uploads/file.bin")
        );
    }
}

#[cfg(test)]
mod voice_channel_shape_tests {
    use super::Channel;

    #[test]
    fn linked_chat_is_part_of_voice_room_metadata() {
        let room: Channel = serde_json::from_value(serde_json::json!({
            "id": "c_voice", "name": "Lobby", "type": "voice",
            "room": "s-lobby", "linkedTextChannelId": "c_voice-chat",
            "position": 10
        })).unwrap();
        assert!(room.is_voice());
        assert_eq!(room.linked_text_channel_id.as_deref(), Some("c_voice-chat"));
        let linked: Channel = serde_json::from_value(serde_json::json!({
            "id": "c_voice-chat", "name": "Lobby-chat", "type": "text",
            "position": 11
        })).unwrap();
        assert!(!linked.is_voice());
        assert_eq!(linked.linked_text_channel_id, None);
    }
}
