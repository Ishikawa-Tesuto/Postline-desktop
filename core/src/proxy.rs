//! One proxy policy shared by reqwest and both WebSocket connections.
//! Never log proxy credentials or include them in diagnostics.
use anyhow::{anyhow, bail, ensure, Context, Result};
use serde::{Deserialize, Serialize};
use std::env;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
};
use url::Url;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProxyMode {
    Direct,
    #[default]
    System,
    Http,
    Socks5,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ProxySettings {
    pub mode: ProxyMode,
    pub host: String,
    pub port: u16,
    pub username: String,
    pub password: String,
}

#[derive(Clone, Debug)]
pub(crate) struct ProxyEndpoint {
    pub mode: ProxyMode,
    pub host: String,
    pub port: u16,
    username: String,
    password: String,
}

impl ProxySettings {
    pub fn validate(&self) -> Result<()> {
        if !matches!(self.mode, ProxyMode::Http | ProxyMode::Socks5) {
            return Ok(());
        }
        ensure!(!self.host.trim().is_empty(), "Enter the proxy host");
        ensure!(self.port > 0, "Enter a valid proxy port (1–65535)");
        ensure!(
            !self.host.chars().any(|c| matches!(c, '/' | '@' | '#' | '?' | ' ' | '\\') || c.is_control()),
            "Proxy host must be a hostname or IP address, without a scheme or path"
        );
        ensure!(self.username.as_bytes().len() <= 255 && self.password.as_bytes().len() <= 255,
            "Proxy credentials are too long");
        ensure!(!self.username.chars().any(char::is_control) && !self.password.chars().any(char::is_control),
            "Proxy credentials must not contain control characters");
        if self.mode == ProxyMode::Socks5 {
            ensure!(self.username.is_empty() == self.password.is_empty(),
                "SOCKS5 username and password must both be provided");
        }
        Ok(())
    }

    pub(crate) fn endpoint(&self, destination: &Url) -> Result<Option<ProxyEndpoint>> {
        match self.mode {
            ProxyMode::Direct => Ok(None),
            ProxyMode::System => {
                if bypass_system_proxy(destination) { return Ok(None); }
                let value = ["HTTPS_PROXY", "https_proxy", "ALL_PROXY", "all_proxy"]
                    .into_iter()
                    .find_map(|name| env::var(name).ok().filter(|s| !s.is_empty()));
                value.map(|value| ProxyEndpoint::from_url(&value).map(Some)).unwrap_or(Ok(None))
            }
            ProxyMode::Http | ProxyMode::Socks5 => {
                self.validate()?;
                Ok(Some(ProxyEndpoint {
                    mode: self.mode,
                    host: self.host.trim().trim_start_matches('[').trim_end_matches(']').to_owned(),
                    port: self.port,
                    username: self.username.clone(),
                    password: self.password.clone(),
                }))
            }
        }
    }
}

fn bypass_system_proxy(destination: &Url) -> bool {
    let host = destination.host_str().unwrap_or("").to_ascii_lowercase();
    if host == "localhost" || host == "127.0.0.1" || host == "::1" { return true; }
    let exclusions = env::var("NO_PROXY").or_else(|_| env::var("no_proxy")).unwrap_or_default();
    exclusions.split(',').any(|raw| {
        let item = raw.trim().to_ascii_lowercase();
        if item == "*" { return true; }
        let domain = item.trim_start_matches('.');
        !domain.is_empty() && (host == domain || host.ends_with(&format!(".{domain}")))
    })
}

impl ProxyEndpoint {
    fn from_url(value: &str) -> Result<Self> {
        let url = Url::parse(value).context("Invalid system proxy address")?;
        let mode = match url.scheme() {
            "http" => ProxyMode::Http,
            "socks5" | "socks5h" => ProxyMode::Socks5,
            _ => bail!("Supported system proxies: HTTP CONNECT or SOCKS5"),
        };
        let host = url.host_str().ok_or_else(|| anyhow!("Proxy hostname is missing"))?;
        ensure!(url.path().is_empty() || url.path() == "/", "Proxy URL must not have a path");
        ensure!(url.query().is_none() && url.fragment().is_none(), "Proxy URL must not have a query or fragment");
        Ok(Self {
            mode,
            host: host.to_owned(),
            port: url.port().unwrap_or(if mode == ProxyMode::Http { 80 } else { 1080 }),
            username: url.username().to_owned(),
            password: url.password().unwrap_or("").to_owned(),
        })
    }

    pub(crate) fn reqwest_proxy(&self) -> Result<reqwest::Proxy> {
        let scheme = if self.mode == ProxyMode::Http { "http" } else { "socks5h" };
        let mut url = Url::parse(&format!("{scheme}://proxy.invalid"))?;
        url.set_host(Some(&self.host)).context("Invalid proxy host")?;
        url.set_port(Some(self.port)).map_err(|_| anyhow!("Invalid proxy port"))?;
        if self.mode == ProxyMode::Socks5 && !self.username.is_empty() {
            url.set_username(&self.username).map_err(|_| anyhow!("Invalid proxy username"))?;
            url.set_password(Some(&self.password)).map_err(|_| anyhow!("Invalid proxy password"))?;
        }
        let proxy = reqwest::Proxy::all(url.as_str()).context("Invalid HTTP proxy settings")?;
        Ok(if self.mode == ProxyMode::Http && !self.username.is_empty() {
            proxy.basic_auth(&self.username, &self.password)
        } else { proxy })
    }

    pub(crate) async fn tunnel(&self, destination: &Url) -> Result<TcpStream> {
        let mut stream = TcpStream::connect((self.host.as_str(), self.port))
            .await.context("Could not reach proxy server")?;
        let host = destination.host_str().ok_or_else(|| anyhow!("Missing gateway host"))?;
        let port = destination.port_or_known_default().ok_or_else(|| anyhow!("Missing gateway port"))?;
        match self.mode {
            ProxyMode::Http => self.http_connect(&mut stream, host, port).await?,
            ProxyMode::Socks5 => self.socks5_connect(&mut stream, host, port).await?,
            _ => bail!("Unsupported tunnel proxy type"),
        }
        Ok(stream)
    }

    async fn http_connect(&self, stream: &mut TcpStream, host: &str, port: u16) -> Result<()> {
        let authority = if host.contains(':') { format!("[{host}]:{port}") } else { format!("{host}:{port}") };
        let auth = if self.username.is_empty() { String::new() } else {
            use base64::Engine;
            let encoded = base64::engine::general_purpose::STANDARD
                .encode(format!("{}:{}", self.username, self.password));
            format!("Proxy-Authorization: Basic {encoded}\r\n")
        };
        let request = format!("CONNECT {authority} HTTP/1.1\r\nHost: {authority}\r\nProxy-Connection: Keep-Alive\r\n{auth}\r\n");
        stream.write_all(request.as_bytes()).await.context("Could not send proxy CONNECT")?;
        let mut response = Vec::new();
        while !response.ends_with(b"\r\n\r\n") {
            let mut byte = [0u8; 1];
            ensure!(response.len() < 8192, "Proxy response headers are too large");
            stream.read_exact(&mut byte).await.context("Proxy did not finish CONNECT response")?;
            response.push(byte[0]);
        }
        let line = response.split(|byte| *byte == b'\n').next().unwrap_or(&[]);
        let success = line.starts_with(b"HTTP/1.1 200 ") || line.starts_with(b"HTTP/1.0 200 ")
            || line == b"HTTP/1.1 200\r" || line == b"HTTP/1.0 200\r";
        ensure!(success, "Proxy refused CONNECT (verify proxy address and credentials)");
        Ok(())
    }

    async fn socks5_connect(&self, stream: &mut TcpStream, host: &str, port: u16) -> Result<()> {
        let auth = !self.username.is_empty();
        stream.write_all(if auth { &[5, 2, 0, 2][..] } else { &[5, 1, 0][..] }).await?;
        let mut choice = [0u8; 2];
        stream.read_exact(&mut choice).await?;
        ensure!(choice[0] == 5, "Invalid SOCKS5 proxy response");
        match choice[1] {
            0 => {},
            2 if auth => {
                let username = self.username.as_bytes();
                let password = self.password.as_bytes();
                let mut packet = vec![1, username.len() as u8];
                packet.extend(username);
                packet.push(password.len() as u8);
                packet.extend(password);
                stream.write_all(&packet).await?;
                let mut result = [0u8; 2];
                stream.read_exact(&mut result).await?;
                ensure!(result == [1, 0], "SOCKS5 authentication failed");
            }
            _ => bail!("SOCKS5 proxy rejected authentication method"),
        }
        ensure!(host.len() <= 255, "Gateway hostname is too long");
        // ATYP=DOMAIN: resolve target through the proxy (no client-side DNS leak).
        let mut packet = vec![5, 1, 0, 3, host.len() as u8];
        packet.extend(host.as_bytes());
        packet.extend(port.to_be_bytes());
        stream.write_all(&packet).await?;
        let mut header = [0u8; 4];
        stream.read_exact(&mut header).await?;
        ensure!(header[0] == 5 && header[1] == 0, "SOCKS5 proxy could not connect to gateway");
        let address_len = match header[3] {
            1 => 4,
            4 => 16,
            3 => {
                let mut len = [0u8; 1];
                stream.read_exact(&mut len).await?;
                len[0] as usize
            }
            _ => bail!("Invalid SOCKS5 address type"),
        };
        let mut discard = vec![0u8; address_len + 2];
        stream.read_exact(&mut discard).await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rejects_invalid_custom_proxy() {
        let proxy = ProxySettings { mode: ProxyMode::Http, host: "".into(), port: 8080, ..Default::default() };
        assert!(proxy.validate().is_err());
        let proxy = ProxySettings { host: "local.test".into(), port: 1080, mode: ProxyMode::Socks5, username: "a".into(), ..Default::default() };
        assert!(proxy.validate().is_err());
    }
    #[test]
    fn accepts_valid_custom_proxy() {
        let proxy = ProxySettings { mode: ProxyMode::Http, host: "127.0.0.1".into(), port: 7890, ..Default::default() };
        assert!(proxy.validate().is_ok());
    }
}
