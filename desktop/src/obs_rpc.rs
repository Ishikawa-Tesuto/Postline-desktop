//! Read-only loopback RPC for the OBS browser source.
use std::{
    collections::{BTreeMap, BTreeSet},
    net::{Ipv4Addr, SocketAddrV4},
    sync::{Arc, RwLock},
    time::Duration,
};

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    runtime::Handle,
    task::{JoinHandle, JoinSet},
    time::timeout,
};

pub(crate) const PORT: u16 = 17845;
const HOST: &str = "127.0.0.1:17845";
const ORIGIN: &str = "http://127.0.0.1:17845";
const MAX_REQUEST: usize = 8192;
const MAX_CONNECTIONS: usize = 8;
const DEFAULT_IMAGE: &[u8] = include_bytes!("../assets/tray.png");

#[derive(Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub(crate) struct VoiceState {
    pub connected: bool,
    pub speaking: bool,
    pub muted: bool,
    pub deafened: bool,
}

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct Image {
    content_type: &'static str,
    bytes: Arc<[u8]>,
}

impl Image {
    pub(crate) fn from_bytes(bytes: Vec<u8>) -> Result<Self> {
        let kind = image::guess_format(&bytes).context("Unrecognized image")?;
        let content_type = match kind {
            image::ImageFormat::Png => "image/png",
            image::ImageFormat::Jpeg => "image/jpeg",
            image::ImageFormat::Gif => "image/gif",
            image::ImageFormat::WebP => "image/webp",
            _ => anyhow::bail!("Use PNG, JPEG, GIF, or WebP"),
        };
        let (width, height) = image::ImageReader::with_format(std::io::Cursor::new(&bytes), kind)
            .into_dimensions()?;
        ensure!(
            width > 0 && height > 0 && width <= 4096 && height <= 4096,
            "Image must be no larger than 4096 × 4096"
        );
        Ok(Self {
            content_type,
            bytes: bytes.into(),
        })
    }
}

#[derive(Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Animation {
    #[default]
    Bounce,
    BounceOnce,
    Shake,
    None,
}

#[derive(Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub(crate) struct Style {
    pub animation: Animation,
    pub shade: u8,
}

impl Default for Style {
    fn default() -> Self {
        Self {
            animation: Animation::Bounce,
            shade: 18,
        }
    }
}

#[derive(Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum GroupMode {
    #[default]
    Include,
    Exclude,
}

#[derive(Clone, Default, Deserialize, Serialize)]
pub(crate) struct Group {
    pub name: String,
    pub mode: GroupMode,
    pub users: BTreeSet<String>,
    #[serde(default)]
    pub excluded: Option<BTreeSet<String>>,
    #[serde(default)]
    pub style: Option<Style>,
    #[serde(default)]
    pub show_names: bool,
    #[serde(default)]
    pub only_speaking: bool,
    #[serde(default)]
    pub spacing: Option<u8>,
}

impl Group {
    fn contains(&self, user: &str) -> bool {
        match &self.excluded {
            Some(excluded) => {
                !excluded.contains(user) && (self.users.is_empty() || self.users.contains(user))
            }
            None => self.users.contains(user) == (self.mode == GroupMode::Include),
        }
    }
}

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct Participant {
    pub id: String,
    pub name: String,
    pub speaking: bool,
}

pub(crate) struct Portraits {
    pub idle: Option<Image>,
    pub speaking: Option<Image>,
    pub avatar: Option<Image>,
}

impl Portraits {
    fn image(&self, index: usize) -> Option<&Image> {
        (if index == 1 {
            self.speaking.as_ref()
        } else {
            None
        })
        .or(self.idle.as_ref())
        .or(self.avatar.as_ref())
    }
}

#[derive(Default)]
pub(crate) struct Data {
    pub voice: VoiceState,
    pub own_id: String,
    pub participants: Vec<Participant>,
    pub groups: BTreeMap<String, Group>,
    pub global: Style,
    pub styles: BTreeMap<String, Style>,
    images: [Option<Image>; 2],
    revisions: [u64; 2],
    remote: BTreeMap<String, (Portraits, u64)>,
}

impl Data {
    pub(crate) fn set_image(&mut self, index: usize, image: Option<Image>) {
        self.images[index] = image;
        self.revisions[index] = self.revisions[index].wrapping_add(1);
    }

    pub(crate) fn has_remote(&self, id: &str) -> bool {
        self.remote.contains_key(id)
    }

    pub(crate) fn local_image(&self, index: usize) -> Option<Vec<u8>> {
        self.images[index]
            .as_ref()
            .map(|image| image.bytes.to_vec())
    }

    pub(crate) fn clear_remote(&mut self) {
        self.remote.clear();
    }

    pub(crate) fn set_remote(&mut self, id: String, images: Portraits) {
        let version = self.remote.get(&id).map_or(1, |(old, version)| {
            if old.idle == images.idle
                && old.speaking == images.speaking
                && old.avatar == images.avatar
            {
                *version
            } else {
                version.wrapping_add(1)
            }
        });
        self.remote.insert(id, (images, version));
    }

    pub(crate) fn retain_remote(&mut self) {
        self.remote
            .retain(|id, _| self.participants.iter().any(|person| &person.id == id));
    }

    fn image(&self, person: &str, index: usize) -> Option<&Image> {
        let remote = self.remote.get(person).map(|(images, _)| images);
        if person == self.own_id && self.images.iter().any(Option::is_some) {
            self.images[index]
                .as_ref()
                .or(self.images[0].as_ref())
                .or_else(|| remote.and_then(|images| images.avatar.as_ref()))
        } else {
            remote.and_then(|images| images.image(index))
        }
    }

    fn version(&self, person: &str) -> String {
        let remote = self.remote.get(person).map_or(0, |(_, revision)| *revision);
        if person == self.own_id {
            format!("{}-{}-{remote}", self.revisions[0], self.revisions[1])
        } else {
            remote.to_string()
        }
    }
}

#[derive(Clone, Copy)]
enum Source<'a> {
    Own,
    User(&'a str),
    Group(&'a str),
}

impl Source<'_> {
    fn group<'a>(&self, data: &'a Data) -> Option<&'a Group> {
        match self {
            Self::Group(id) => data.groups.get(*id),
            _ => None,
        }
    }

    fn includes(&self, person: &str, data: &Data) -> bool {
        match self {
            Self::Own => person == data.own_id,
            Self::User(id) => person == *id,
            Self::Group(id) => data
                .groups
                .get(*id)
                .is_some_and(|group| group.contains(person)),
        }
    }
}

fn source_path(path: &str) -> (Source<'_>, &str) {
    for (prefix, is_group) in [("group/", true), ("user/", false)] {
        if let Some((id, asset)) = path
            .strip_prefix(prefix)
            .and_then(|path| path.split_once('/'))
        {
            return (
                if is_group {
                    Source::Group(id)
                } else {
                    Source::User(id)
                },
                asset,
            );
        }
    }
    (Source::Own, path)
}

pub(crate) struct Server(JoinHandle<()>);

impl Server {
    pub(crate) fn start(runtime: &Handle, token: String, data: Arc<RwLock<Data>>) -> Result<Self> {
        let listener = std::net::TcpListener::bind(SocketAddrV4::new(Ipv4Addr::LOCALHOST, PORT))
            .context("Cannot start the OBS loopback server")?;
        listener.set_nonblocking(true)?;
        let listener = {
            let _context = runtime.enter();
            TcpListener::from_std(listener)?
        };
        Ok(Self(runtime.spawn(serve(listener, token, data))))
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.0.abort();
    }
}

pub(crate) fn url(token: &str, source: &str) -> String {
    format!("{ORIGIN}/{token}/{source}")
}

async fn serve(listener: TcpListener, token: String, data: Arc<RwLock<Data>>) {
    let path = Arc::<str>::from(format!("/{token}/"));
    let mut connections = JoinSet::new();
    loop {
        tokio::select! {
            _ = connections.join_next(), if !connections.is_empty() => {}
            accepted = listener.accept(), if connections.len() < MAX_CONNECTIONS => {
                let Ok((socket, _)) = accepted else { break; };
                let (path, data) = (path.clone(), data.clone());
                connections.spawn(async move {
                    let _ = timeout(Duration::from_secs(2), connection(socket, &path, &data)).await;
                });
            }
        }
    }
}

struct Request<'a> {
    method: &'a str,
    path: &'a str,
    body: &'a [u8],
}

fn parse_request(buffer: &[u8]) -> Result<Option<Request<'_>>> {
    let Some(end) = buffer.windows(4).position(|bytes| bytes == b"\r\n\r\n") else {
        return Ok(None);
    };
    let mut lines = std::str::from_utf8(&buffer[..end])?.split("\r\n");
    let mut start = lines.next().unwrap_or_default().split(' ');
    let (Some(method), Some(path), Some(version), None) =
        (start.next(), start.next(), start.next(), start.next())
    else {
        anyhow::bail!("Invalid HTTP request");
    };
    ensure!(
        version == "HTTP/1.1" && path.starts_with('/'),
        "Invalid HTTP request"
    );
    let mut host = false;
    let mut length = None;
    for line in lines {
        let (name, value) = line.split_once(':').context("Invalid HTTP header")?;
        let value = value.trim();
        if name.eq_ignore_ascii_case("host") {
            ensure!(!host && value == HOST, "Invalid Host");
            host = true;
        } else if name.eq_ignore_ascii_case("origin") {
            ensure!(value == ORIGIN, "Invalid Origin");
        } else if name.eq_ignore_ascii_case("content-length") {
            ensure!(length.is_none(), "Duplicate Content-Length");
            length = Some(value.parse::<usize>()?);
        } else if name.eq_ignore_ascii_case("transfer-encoding") {
            anyhow::bail!("Transfer-Encoding is unsupported");
        }
    }
    ensure!(host, "Missing Host");
    let length = length.unwrap_or_default();
    ensure!(length <= 1024, "Request body too large");
    let body_start = end + 4;
    Ok(buffer
        .get(body_start..body_start + length)
        .map(|body| Request { method, path, body }))
}

struct Response {
    status: &'static str,
    content_type: &'static str,
    body: Arc<[u8]>,
}

impl Response {
    fn new(status: &'static str, content_type: &'static str, body: impl Into<Arc<[u8]>>) -> Self {
        Self {
            status,
            content_type,
            body: body.into(),
        }
    }
}

fn route(request: Request<'_>, prefix: &str, data: &RwLock<Data>) -> Response {
    let Some(path) = request
        .path
        .split('?')
        .next()
        .unwrap_or_default()
        .strip_prefix(prefix)
    else {
        return Response::new("404 Not Found", "text/plain", b"Not found".as_slice());
    };
    let (source, asset) = source_path(path);
    match (request.method, asset) {
        ("GET", "") => Response::new(
            "200 OK",
            "text/html; charset=utf-8",
            include_bytes!("../assets/obs/overlay.html").as_slice(),
        ),
        ("GET", "overlay.js") => Response::new(
            "200 OK",
            "application/javascript",
            include_bytes!("../assets/obs/overlay.js").as_slice(),
        ),
        ("GET", "overlay.css") => Response::new(
            "200 OK",
            "text/css",
            include_bytes!("../assets/obs/overlay.css").as_slice(),
        ),
        ("GET", asset) if asset.starts_with("image/") => {
            let Some((person, slot)) = asset
                .strip_prefix("image/")
                .and_then(|asset| asset.split_once('/'))
            else {
                return Response::new("404 Not Found", "text/plain", b"Not found".as_slice());
            };
            let data = data.read().unwrap();
            if !matches!(slot, "idle" | "speaking")
                || !source.includes(person, &data)
                || !data.voice.connected
                || !data.participants.iter().any(|entry| entry.id == person)
            {
                return Response::new("404 Not Found", "text/plain", b"Not found".as_slice());
            }
            match data.image(person, usize::from(slot == "speaking")) {
                Some(image) => Response::new("200 OK", image.content_type, image.bytes.clone()),
                None => Response::new("200 OK", "image/png", DEFAULT_IMAGE),
            }
        }
        ("POST", "rpc") => {
            let data = data.read().unwrap();
            let reply = rpc_reply(request.body, &data, source);
            Response::new(
                "200 OK",
                "application/json",
                serde_json::to_vec(&reply).expect("serializable RPC reply"),
            )
        }
        _ => Response::new("404 Not Found", "text/plain", b"Not found".as_slice()),
    }
}

fn rpc_reply(bytes: &[u8], data: &Data, source: Source<'_>) -> Value {
    let error = |id, code, message: &str| json!({"jsonrpc":"2.0","id":id,"error":{"code":code,"message":message}});
    let Ok(request) = serde_json::from_slice::<Value>(bytes) else {
        return error(Value::Null, -32700, "Parse error");
    };
    let id = request["id"].clone();
    if request["jsonrpc"] != "2.0"
        || request["method"].as_str().is_none()
        || !(id.is_string() || id.as_i64().is_some())
    {
        return error(Value::Null, -32600, "Invalid request");
    }
    if request["method"] != "voice.getState" {
        return error(id, -32601, "Method not found");
    }
    if request.get("params").is_some() {
        return error(id, -32602, "Invalid parameters");
    }
    let group = source.group(data);
    let participants = data.participants.iter()
        .filter(|person| data.voice.connected && source.includes(&person.id, data))
        .filter(|person| person.speaking || !group.is_some_and(|group| group.only_speaking))
        .map(|person| {
            let style = data.styles.get(&person.id).copied()
                .or_else(|| group.and_then(|group| group.style)).unwrap_or(data.global);
            json!({
                "id": person.id, "name": person.name, "speaking": person.speaking, "imageRevision": data.version(&person.id),
                "style": style,
            })
        }).collect::<Vec<_>>();
    json!({
        "jsonrpc": "2.0", "id": id, "result": {
            "connected": data.voice.connected, "speaking": data.voice.speaking,
            "muted": data.voice.muted, "deafened": data.voice.deafened, "participants": participants,
            "showNames": group.is_some_and(|group| group.show_names),
            "spacing": group.and_then(|group| group.spacing).unwrap_or(8),
        }
    })
}

async fn connection(mut socket: TcpStream, prefix: &str, data: &RwLock<Data>) -> Result<()> {
    let mut buffer = [0; MAX_REQUEST];
    let mut filled = 0;
    let response = loop {
        if filled == buffer.len() {
            break Response::new(
                "400 Bad Request",
                "text/plain",
                b"Request too large".as_slice(),
            );
        }
        let count = socket.read(&mut buffer[filled..]).await?;
        if count == 0 {
            return Ok(());
        }
        filled += count;
        match parse_request(&buffer[..filled]) {
            Ok(Some(request)) => break route(request, prefix, data),
            Ok(None) => {}
            Err(_) => {
                break Response::new(
                    "400 Bad Request",
                    "text/plain",
                    b"Invalid request".as_slice(),
                );
            }
        }
    };
    let header = format!(
        "HTTP/1.1 {}\r\nContent-Type: {}\r\nContent-Length: {}\r\nConnection: close\r\nCache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\nReferrer-Policy: no-referrer\r\nContent-Security-Policy: default-src 'none'; script-src 'self'; style-src 'self'; img-src 'self'; connect-src 'self'; frame-ancestors 'none'\r\n\r\n",
        response.status,
        response.content_type,
        response.body.len(),
    );
    socket.write_all(header.as_bytes()).await?;
    socket.write_all(&response.body).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn request(
        addr: std::net::SocketAddr,
        method: &str,
        path: &str,
        origin: &str,
        body: &str,
    ) -> String {
        let mut socket = TcpStream::connect(addr).await.unwrap();
        socket.write_all(format!(
            "{method} {path} HTTP/1.1\r\nHost: {HOST}\r\nOrigin: {origin}\r\nContent-Length: {}\r\n\r\n{body}", body.len()
        ).as_bytes()).await.unwrap();
        let mut response = Vec::new();
        socket.read_to_end(&mut response).await.unwrap();
        String::from_utf8_lossy(&response).into_owned()
    }

    #[test]
    fn sources_filter_the_current_voice_roster_and_apply_individual_styles() {
        let mut data = Data {
            own_id: "alice".into(),
            participants: [("alice", false), ("bob", true), ("carol", false)]
                .into_iter()
                .map(|(id, speaking)| Participant {
                    id: id.into(),
                    name: id.into(),
                    speaking,
                })
                .collect(),
            ..Data::default()
        };
        data.groups.insert(
            "team".into(),
            Group {
                users: BTreeSet::from(["bob".into(), "offline".into()]),
                ..Group::default()
            },
        );
        data.styles.insert(
            "bob".into(),
            Style {
                animation: Animation::BounceOnce,
                shade: 35,
            },
        );
        let state = |data: &Data, source: Source<'_>| {
            rpc_reply(
                br#"{"jsonrpc":"2.0","id":1,"method":"voice.getState"}"#,
                data,
                source,
            )["result"]["participants"]
                .clone()
        };
        let ids = |participants: Value| {
            participants
                .as_array()
                .unwrap()
                .iter()
                .map(|person| person["id"].as_str().unwrap().to_owned())
                .collect::<Vec<_>>()
        };
        assert_eq!(state(&data, Source::Group("team")), json!([]));
        data.voice.connected = true;
        let included = state(&data, Source::Group("team"));
        assert_eq!(
            included[0]["style"],
            json!({"animation":"bounce_once","shade":35})
        );
        assert_eq!(included[0]["speaking"], true);
        assert_eq!(ids(included), ["bob"]);
        assert_eq!(ids(state(&data, Source::Own)), ["alice"]);
        assert_eq!(ids(state(&data, Source::User("carol"))), ["carol"]);
        assert_eq!(state(&data, Source::User("offline")), json!([]));
        data.groups.get_mut("team").unwrap().mode = GroupMode::Exclude;
        assert_eq!(ids(state(&data, Source::Group("team"))), ["alice", "carol"]);

        let group = data.groups.get_mut("team").unwrap();
        group.excluded = Some(BTreeSet::from(["bob".into()]));
        group.users = BTreeSet::from(["alice".into(), "bob".into()]);
        assert_eq!(ids(state(&data, Source::Group("team"))), ["alice"]);
        let group = data.groups.get_mut("team").unwrap();
        group.users.clear();
        group.excluded = Some(BTreeSet::from(["carol".into()]));
        group.only_speaking = true;
        group.show_names = true;
        group.spacing = Some(24);
        let reply = rpc_reply(
            br#"{"jsonrpc":"2.0","id":1,"method":"voice.getState"}"#,
            &data,
            Source::Group("team"),
        );
        assert_eq!(ids(reply["result"]["participants"].clone()), ["bob"]);
        assert_eq!(reply["result"]["participants"][0]["name"], "bob");
        assert_eq!(reply["result"]["showNames"], true);
        assert_eq!(reply["result"]["spacing"], 24);

        let data = RwLock::new(data);
        let image = || {
            route(
                Request {
                    method: "GET",
                    path: "/secret/user/carol/image/carol/idle",
                    body: &[],
                },
                "/secret/",
                &data,
            )
        };
        assert_eq!(image().status, "200 OK");
        data.write()
            .unwrap()
            .participants
            .retain(|person| person.id != "carol");
        assert_eq!(image().status, "404 Not Found");
    }

    #[tokio::test]
    async fn overlay_rpc_serves_live_state_and_requires_the_private_path_and_origin() {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let address = listener.local_addr().unwrap();
        let data = Arc::new(RwLock::new(Data::default()));
        let server = Server(tokio::spawn(serve(
            listener,
            "secret".to_owned(),
            data.clone(),
        )));
        const RPC: &str = r#"{"jsonrpc":"2.0","id":9,"method":"voice.getState"}"#;

        let page = request(address, "GET", "/secret/", ORIGIN, "").await;
        assert!(page.starts_with("HTTP/1.1 200"));
        assert!(page.contains(r#"src="overlay.js""#));
        assert!(
            request(address, "POST", "/other/rpc", ORIGIN, RPC)
                .await
                .starts_with("HTTP/1.1 404")
        );
        assert!(
            request(address, "POST", "/secret/rpc", "http://example.test", RPC)
                .await
                .starts_with("HTTP/1.1 400")
        );

        data.write().unwrap().voice = VoiceState {
            connected: true,
            speaking: true,
            ..Default::default()
        };
        let response = request(address, "POST", "/secret/rpc", ORIGIN, RPC).await;
        let reply: Value =
            serde_json::from_str(response.split_once("\r\n\r\n").unwrap().1).unwrap();
        assert_eq!(reply["id"], 9);
        assert_eq!(reply["result"]["speaking"], true);

        data.write().unwrap().voice = VoiceState {
            connected: true,
            muted: true,
            ..Default::default()
        };
        let response = request(address, "POST", "/secret/rpc", ORIGIN, RPC).await;
        let reply: Value =
            serde_json::from_str(response.split_once("\r\n\r\n").unwrap().1).unwrap();
        assert_eq!(reply["result"]["speaking"], false);
        assert_eq!(reply["result"]["muted"], true);
        drop(server);
    }
}
