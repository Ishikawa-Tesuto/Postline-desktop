use std::{cmp::Ordering, time::Duration};

use reqwest::{
    header::{ACCEPT, LINK, RETRY_AFTER, USER_AGENT},
    Client, StatusCode,
};
use semver::Version;
use serde::Deserialize;

const REPOSITORY: &str = "Ishikawa-Tesuto/Postline-desktop";
const PAGE_SIZE: u32 = 30;
const MAX_RESPONSE_BYTES: usize = 4 * 1024 * 1024;
const CHECK_TIMEOUT: Duration = Duration::from_secs(15);

#[derive(Debug, PartialEq, Eq)]
pub enum UpdateStatus {
    Available { version: String, release_url: String },
    UpToDate,
    NoCompatibleRelease,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UpdateCheckError {
    Network,
    RateLimited,
    Unavailable,
}

#[derive(Deserialize)]
struct Release {
    tag_name: String,
    draft: bool,
    prerelease: bool,
    assets: Vec<Asset>,
}

#[derive(Deserialize)]
struct Asset {
    name: String,
    state: String,
}

fn package_suffix(os: &str, arch: &str) -> Option<String> {
    match (os, arch) {
        ("linux", "x86_64" | "aarch64") => Some(format!("linux-{arch}.tar.gz")),
        ("windows", "x86_64") => Some("windows-x64.zip".to_owned()),
        _ => None,
    }
}

impl Release {
    fn compatible_version(&self, current: &Version, package_suffix: &str) -> Option<Version> {
        let version = Version::parse(self.tag_name.strip_prefix('v')?).ok()?;
        let preview = !version.pre.is_empty();
        if self.draft || self.prerelease != preview || (preview && current.pre.is_empty()) {
            return None;
        }
        let package = format!("Postline-{version}-{package_suffix}");
        self.assets
            .iter()
            .any(|asset| asset.name == package && asset.state == "uploaded")
            .then_some(version)
    }
}

fn update_status(current: &Version, latest: Option<Version>) -> UpdateStatus {
    match latest {
        Some(version) if version.cmp_precedence(current) == Ordering::Greater => {
            let release_url = format!("https://github.com/{REPOSITORY}/releases/tag/v{version}");
            UpdateStatus::Available {
                version: version.to_string(),
                release_url,
            }
        }
        Some(_) => UpdateStatus::UpToDate,
        None => UpdateStatus::NoCompatibleRelease,
    }
}

pub(crate) async fn check(
    client: &Client,
    running_version: &str,
) -> Result<UpdateStatus, UpdateCheckError> {
    let current = Version::parse(running_version).map_err(|_| UpdateCheckError::Unavailable)?;
    let Some(suffix) = package_suffix(std::env::consts::OS, std::env::consts::ARCH) else {
        return Ok(UpdateStatus::NoCompatibleRelease);
    };
    let endpoint = format!("https://api.github.com/repos/{REPOSITORY}/releases");
    tokio::time::timeout(
        CHECK_TIMEOUT,
        check_feed(client, &endpoint, &current, &suffix),
    )
    .await
    .map_err(|_| UpdateCheckError::Network)?
}

async fn check_feed(
    client: &Client,
    endpoint: &str,
    current: &Version,
    package_suffix: &str,
) -> Result<UpdateStatus, UpdateCheckError> {
    let mut latest: Option<Version> = None;
    let mut page = 1;
    loop {
        let mut response = client
            .get(endpoint)
            .query(&[("per_page", PAGE_SIZE), ("page", page)])
            .header(USER_AGENT, "Postline")
            .header(ACCEPT, "application/vnd.github+json")
            .header("X-GitHub-Api-Version", "2026-03-10")
            .send()
            .await
            .map_err(|_| UpdateCheckError::Network)?;
        let status = response.status();
        let headers = response.headers();
        let rate_limited = headers.contains_key(RETRY_AFTER)
            || headers.get("x-ratelimit-remaining").is_some_and(|value| value == "0");
        if status == StatusCode::TOO_MANY_REQUESTS || (status == StatusCode::FORBIDDEN && rate_limited) {
            return Err(UpdateCheckError::RateLimited);
        }
        if status != StatusCode::OK {
            return Err(UpdateCheckError::Unavailable);
        }

        // Advance at the same API endpoint even if the Link header includes another host.
        let has_next_page = headers
            .get_all(LINK)
            .iter()
            .filter_map(|value| value.to_str().ok())
            .flat_map(|value| value.split(','))
            .any(|link| link.split(';').skip(1).any(|part| part.trim() == "rel=\"next\""));
        let mut body = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(|_| UpdateCheckError::Network)? {
            if body.len() + chunk.len() > MAX_RESPONSE_BYTES {
                return Err(UpdateCheckError::Unavailable);
            }
            body.extend_from_slice(&chunk);
        }
        let releases: Vec<Release> =
            serde_json::from_slice(&body).map_err(|_| UpdateCheckError::Unavailable)?;
        for version in releases
            .iter()
            .filter_map(|release| release.compatible_version(current, package_suffix))
        {
            if latest.as_ref().is_none_or(|best| version.cmp_precedence(best).is_gt()) {
                latest = Some(version);
            }
        }
        if !has_next_page {
            return Ok(update_status(current, latest));
        }
        page += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};
    use tokio::{
        io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
        net::TcpListener,
    };

    fn release(tag: &str, preview: bool, suffix: &str) -> Value {
        json!({
            "tag_name": tag,
            "draft": false,
            "prerelease": preview,
            "assets": [{
                "name": format!("Postline-{}-{suffix}", tag.trim_start_matches('v')),
                "state": "uploaded",
            }],
        })
    }

    #[test]
    fn stable_build_requires_an_uploaded_package_for_its_platform() {
        let current = Version::parse("0.1.0").unwrap();
        let linux = package_suffix("linux", "x86_64").unwrap();
        let windows = package_suffix("windows", "x86_64").unwrap();
        assert_eq!(package_suffix("linux", "aarch64").as_deref(), Some("linux-aarch64.tar.gz"));
        assert!(package_suffix("windows", "aarch64").is_none());

        let mut unpublished = release("v0.2.0", false, &linux);
        unpublished["draft"] = json!(true);
        let mut uploading = release("v0.2.0", false, &linux);
        uploading["assets"][0]["state"] = json!("new");
        for rejected in [
            unpublished,
            uploading,
            release("v0.2.0", false, &windows),
            release("v0.2.0-alpha.1", true, &linux),
            release("v0.2.0-alpha.1", false, &linux),
            release("v0.2.0", true, &linux),
            release("latest", false, &linux),
        ] {
            let release: Release = serde_json::from_value(rejected).unwrap();
            assert!(release.compatible_version(&current, &linux).is_none());
        }
        assert_eq!(update_status(&current, None), UpdateStatus::NoCompatibleRelease);
        let rebuilt = Version::parse("0.1.0+ci.23").unwrap();
        assert_eq!(update_status(&current, Some(rebuilt)), UpdateStatus::UpToDate);
    }

    #[test]
    fn prerelease_build_can_update_to_a_new_preview_or_a_stable_build() {
        let current = Version::parse("0.2.0-alpha.2").unwrap();
        let suffix = package_suffix("windows", "x86_64").unwrap();
        for tag in ["v0.2.0-alpha.10", "v0.2.0"] {
            let release: Release = serde_json::from_value(release(tag, tag.contains('-'), &suffix)).unwrap();
            assert_eq!(
                update_status(&current, release.compatible_version(&current, &suffix)),
                UpdateStatus::Available {
                    version: tag[1..].to_owned(),
                    release_url: format!("https://github.com/{REPOSITORY}/releases/tag/{tag}"),
                }
            );
        }
    }

    #[tokio::test]
    async fn release_check_reads_pages_at_the_same_endpoint_and_uses_the_highest_version() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}/releases", listener.local_addr().unwrap());
        let serve = tokio::spawn(async move {
            for (page, tag, headers) in [
                (1, "v0.2.0", "Link: <https://example.invalid/other?page=2>; rel=\"next\"\r\n"),
                (2, "v0.10.0", ""),
            ] {
                let suffix = "linux-x86_64.tar.gz";
                let (stream, _) = listener.accept().await.unwrap();
                let mut stream = BufReader::new(stream);
                let mut request = String::new();
                loop {
                    let before = request.len();
                    let read = stream.read_line(&mut request).await.unwrap();
                    if read == 0 || &request[before..] == "\r\n" {
                        break;
                    }
                }
                assert!(request.starts_with(&format!("GET /releases?per_page={PAGE_SIZE}&page={page} ")));
                let request = request.to_ascii_lowercase();
                assert!(request.contains("\r\nuser-agent: postline\r\n"));
                assert!(!request.contains("\r\nauthorization:"));
                let body = json!([release(tag, false, suffix)]).to_string();
                let response = format!(
                    "HTTP/1.1 200 OK\r\n{headers}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                stream.get_mut().write_all(response.as_bytes()).await.unwrap();
            }
        });
        let client = Client::builder().no_proxy().build().unwrap();
        let result = tokio::time::timeout(Duration::from_secs(5), check_feed(
            &client,
            &endpoint,
            &Version::parse("0.1.0").unwrap(),
            "linux-x86_64.tar.gz",
        )).await.unwrap().unwrap();
        assert_eq!(result, UpdateStatus::Available {
            version: "0.10.0".to_owned(),
            release_url: format!("https://github.com/{REPOSITORY}/releases/tag/v0.10.0"),
        });
        serve.await.unwrap();
    }
}
