//! Account-scoped attachment downloads shared by previews, viewers and saving.
use std::{
    collections::VecDeque,
    sync::{Arc, Mutex},
};

use postline_core::{Api, Session};
use tokio::sync::OnceCell;

const MAX_BYTES: usize = 128 * 1024 * 1024;
const MAX_ENTRIES: usize = 128;

pub(super) type Bytes = Arc<Vec<u8>>;
type Download = std::result::Result<Bytes, Arc<str>>;
type Entry = Arc<OnceCell<Download>>;

#[derive(Clone, Default)]
pub(super) struct Cache(Arc<Mutex<VecDeque<(String, Entry)>>>);

impl Cache {
    fn entry(&self, source: &str) -> Entry {
        let mut entries = self.0.lock().expect("attachment cache");
        entries.retain(|(_, entry)| entry.initialized() || Arc::strong_count(entry) > 1);
        let entry = entries
            .iter()
            .position(|(key, _)| key == source)
            .and_then(|index| entries.remove(index))
            .map_or_else(|| Arc::new(OnceCell::new()), |(_, entry)| entry);
        entries.push_back((source.to_owned(), entry.clone()));
        entry
    }

    fn trim(&self, used: &Entry) {
        let mut entries = self.0.lock().expect("attachment cache");
        if let Some(index) = entries
            .iter()
            .position(|(_, entry)| Arc::ptr_eq(entry, used))
        {
            let used = entries.remove(index).expect("cache entry exists");
            entries.push_back(used);
        }
        let mut bytes = 0;
        let mut count = 0;
        entries.make_contiguous().reverse();
        entries.retain_mut(|(_, entry)| {
            let Some(result) = entry.get() else {
                return Arc::strong_count(entry) > 1;
            };
            let Ok(data) = result else { return false };
            bytes += data.len();
            count += 1;
            bytes <= MAX_BYTES && count <= MAX_ENTRIES
        });
        entries.make_contiguous().reverse();
    }

    pub(super) fn seed(&self, source: &str, bytes: Bytes) {
        let entry = self.entry(source);
        let _ = entry.set(Ok(bytes));
        self.trim(&entry);
    }

    pub(super) async fn download(
        &self,
        api: &Api,
        session: Option<&Session>,
        source: &str,
    ) -> anyhow::Result<Bytes> {
        self.load(source, || api.media_image(session, source)).await
    }

    pub(super) async fn playable(
        &self,
        api: &Api,
        session: &Session,
        source: &str,
    ) -> anyhow::Result<Bytes> {
        anyhow::ensure!(
            api.can_play_attachment(source),
            crate::locale::tr("media_player.download_failed")
        );
        self.load(source, || api.download_playable_attachment(session, source))
            .await
    }

    async fn load<F, Fut>(&self, source: &str, fetch: F) -> anyhow::Result<Bytes>
    where
        F: FnOnce() -> Fut,
        Fut: std::future::Future<Output = anyhow::Result<Vec<u8>>>,
    {
        let entry = self.entry(source);
        let result = entry
            .get_or_init(|| async {
                let _perf = gpui::postline_perf::span("media.bytes.fetch");
                fetch()
                    .await
                    .map(Arc::new)
                    .map_err(|error| Arc::<str>::from(error.to_string()))
            })
            .await
            .clone();
        self.trim(&entry);
        result.map_err(|error| anyhow::anyhow!("{error}"))
    }
}

pub(super) fn image_format(bytes: &[u8]) -> anyhow::Result<gpui::ImageFormat> {
    let reader = image::ImageReader::new(std::io::Cursor::new(bytes)).with_guessed_format()?;
    Ok(match reader.format() {
        Some(image::ImageFormat::Png) => gpui::ImageFormat::Png,
        Some(image::ImageFormat::Jpeg) => gpui::ImageFormat::Jpeg,
        Some(image::ImageFormat::WebP) => gpui::ImageFormat::Webp,
        Some(image::ImageFormat::Gif) => gpui::ImageFormat::Gif,
        _ => anyhow::bail!(crate::locale::tr("viewer.unsupported_image")),
    })
}

pub(super) fn image_metadata(bytes: &[u8]) -> anyhow::Result<(gpui::ImageFormat, u32, u32)> {
    let format = image_format(bytes)?;
    let mut reader = image::ImageReader::new(std::io::Cursor::new(bytes)).with_guessed_format()?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(8192);
    limits.max_image_height = Some(8192);
    limits.max_alloc = Some(96 * 1024 * 1024);
    reader.limits(limits);
    let (width, height) = reader.into_dimensions()?;
    anyhow::ensure!(width > 0 && height > 0 && width <= 8192 && height <= 8192,
        crate::locale::tr("viewer.unsupported_image"));
    Ok((format, width, height))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[tokio::test]
    async fn viewer_reuses_preview_download_and_joiners_share_one_request() {
        let cache = Cache::default();
        let requests = AtomicUsize::new(0);
        let fetch = || async {
            requests.fetch_add(1, Ordering::Relaxed);
            tokio::task::yield_now().await;
            Ok(vec![12, 34])
        };
        let (preview, viewer) = tokio::join!(
            cache.load("/uploads/image", fetch),
            cache.load("/uploads/image", fetch)
        );
        let (preview, viewer) = (preview.unwrap(), viewer.unwrap());
        assert!(Arc::ptr_eq(&preview, &viewer));
        assert!(Arc::ptr_eq(
            &preview,
            &cache.load("/uploads/image", fetch).await.unwrap()
        ));
        assert_eq!(requests.load(Ordering::Relaxed), 1);
    }

    #[tokio::test]
    async fn a_failed_download_can_be_retried() {
        let cache = Cache::default();
        assert!(cache
            .load("media", || async { anyhow::bail!("offline") })
            .await
            .is_err());
        let media = cache
            .load("media", || async { Ok(vec![42]) })
            .await
            .unwrap();
        assert_eq!(media.as_slice(), &[42]);
    }

    #[tokio::test]
    async fn cancelling_an_obsolete_consumer_does_not_poison_a_shared_download() {
        let cache = Cache::default();
        let mut obsolete = Box::pin(cache.load("media", std::future::pending));
        let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
        assert!(std::future::Future::poll(obsolete.as_mut(), &mut cx).is_pending());
        let mut viewer = Box::pin(cache.load("media", || async { Ok(vec![42]) }));
        assert!(std::future::Future::poll(viewer.as_mut(), &mut cx).is_pending());

        drop(obsolete);
        let media = tokio::time::timeout(std::time::Duration::from_secs(2), viewer)
            .await.unwrap().unwrap();
        assert_eq!(media.as_slice(), &[42]);
    }
}
