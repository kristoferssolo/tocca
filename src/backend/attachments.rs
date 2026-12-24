//! Images attached to Jira tickets, for the thread panel.
//!
//! Jira serves attachment content only to a signed-in account, and the
//! webview cannot send the API token, so the backend downloads an image when
//! a panel first shows it and hands it over as a `data:` URL. That works the
//! same in process on desktop and over HTTP for the browser client, and the
//! token never reaches the page. An attachment never changes, so its bytes
//! stay in a disk cache keyed by attachment id, bounded by size and age.

use crate::{
    backend::{ApiError, Backend},
    domain::{Attachment, Context},
    sources::jira::{JiraClient, JiraError},
};
use base64::{Engine, encoded_len, engine::general_purpose::STANDARD};
use dioxus::logger::tracing::warn;
use std::{
    cmp::Reverse,
    ffi::OsStr,
    fmt::Write as _,
    io,
    path::{Path, PathBuf},
    process,
    sync::atomic::{AtomicU64, Ordering},
    time::{Duration, SystemTime},
};
use tokio::{fs, spawn};

/// How much the cache keeps at most before dropping its oldest files
const MAX_CACHE_BYTES: u64 = 200 * 1024 * 1024;

/// How long the cache keeps a file at most
const MAX_CACHE_AGE: Duration = Duration::from_hours(30 * 24);

/// How long a `.partial` file is spared before `prune` drops it as abandoned
const STALE_PARTIAL_AGE: Duration = Duration::from_mins(5);

/// Numbers the cache's writes, to name their temporary files
static WRITES: AtomicU64 = AtomicU64::new(0);

impl Backend {
    /// The image attachment `id` as a `data:` URL. Only an image that a
    /// ticket in the inbox shows in place can be asked for.
    ///
    /// # Errors
    ///
    /// Fails without a live backend or Jira, for any other attachment, or
    /// when Jira does not send it.
    pub async fn jira_attachment(&self, id: &str) -> Result<String, ApiError> {
        let live = self.live()?;
        let images = live
            .attachments
            .as_ref()
            .ok_or(ApiError::JiraNotConfigured)?;
        let snapshot = live.service.snapshot();
        let attachment = snapshot
            .threads
            .iter()
            .flat_map(|thread| &thread.contexts)
            .filter_map(|context| match &context.context {
                Context::Ticket(ticket) => Some(&ticket.discussion.attachments),
                _ => None,
            })
            .flatten()
            .find(|attachment| attachment.id == id && attachment.shows_inline())
            .ok_or_else(|| ApiError::UnknownAttachment(id.to_owned()))?;
        images
            .data_url(attachment)
            .await
            .map_err(ApiError::Attachment)
    }
}

/// Downloads attachment images and keeps them on disk
#[derive(Debug)]
pub struct AttachmentImages {
    client: JiraClient,
    cache: DiskCache,
}

impl AttachmentImages {
    /// Downloads with `client` and caches in `dir`, which is created when
    /// first needed
    #[must_use]
    pub const fn new(client: JiraClient, dir: PathBuf) -> Self {
        Self {
            client,
            cache: DiskCache {
                dir,
                max_bytes: MAX_CACHE_BYTES,
                max_age: MAX_CACHE_AGE,
            },
        }
    }

    /// `attachment` as a `data:` URL, from the cache or else from Jira.
    /// Failing to cache is only logged.
    ///
    /// # Errors
    ///
    /// Any [`JiraError`] from the download, such as one for an image larger
    /// than [`Attachment::INLINE_LIMIT`].
    pub async fn data_url(&self, attachment: &Attachment) -> Result<String, JiraError> {
        if let Some(bytes) = self.cache.read(&attachment.id).await {
            return Ok(data_url(attachment, &bytes));
        }
        let bytes = self
            .client
            .attachment_content(&attachment.id, Attachment::INLINE_LIMIT)
            .await?;
        if let Err(error) = self.cache.write(&attachment.id, &bytes).await {
            warn!(failure = %error.kind(), "Could not cache a Jira attachment");
        }
        Ok(data_url(attachment, &bytes))
    }
}

fn data_url(attachment: &Attachment, bytes: &[u8]) -> String {
    let encoded = encoded_len(bytes.len(), true).unwrap_or(0);
    let mut out = String::with_capacity(
        "data:;base64,"
            .len()
            .saturating_add(attachment.mime_type.len())
            .saturating_add(encoded),
    );
    let _ = write!(out, "data:{};base64,", attachment.mime_type);
    STANDARD.encode_string(bytes, &mut out);
    out
}

/// Files named by attachment id in `dir`. Each write drops files older than
/// `max_age`, then the oldest ones until the rest fit in `max_bytes`.
#[derive(Debug, Clone)]
struct DiskCache {
    dir: PathBuf,
    max_bytes: u64,
    max_age: Duration,
}

impl DiskCache {
    /// The cached file for `id`, which must be a decimal number so that it
    /// cannot name another path
    fn path(&self, id: &str) -> Option<PathBuf> {
        (!id.is_empty() && id.bytes().all(|byte| byte.is_ascii_digit())).then(|| self.dir.join(id))
    }

    async fn read(&self, id: &str) -> Option<Vec<u8>> {
        fs::read(self.path(id)?).await.ok()
    }

    /// Writes through a temporary file, so a reader never sees half a file.
    /// Two panels may fetch the same image at once, so each write has a
    /// temporary file of its own.
    async fn write(&self, id: &str, bytes: &[u8]) -> io::Result<()> {
        let path = self
            .path(id)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "not an attachment id"))?;
        fs::create_dir_all(&self.dir).await?;
        let write = WRITES.fetch_add(1, Ordering::Relaxed);
        let partial = path.with_extension(format!("{}-{write}.partial", process::id()));
        if let Err(error) = fs::write(&partial, bytes).await {
            let _ = fs::remove_file(&partial).await;
            return Err(error);
        }
        if let Err(error) = fs::rename(&partial, &path).await {
            let _ = fs::remove_file(&partial).await;
            return Err(error);
        }
        let cache = self.clone();
        spawn(async move {
            if let Err(error) = cache.prune().await {
                warn!(failure = %error.kind(), "Could not prune cached Jira attachments");
            }
        });
        Ok(())
    }

    async fn prune(&self) -> io::Result<()> {
        let now = SystemTime::now();
        let partial_ttl = self.max_age.min(STALE_PARTIAL_AGE);
        let mut kept = Vec::new();
        let mut entries = fs::read_dir(&self.dir).await?;
        while let Some(entry) = entries.next_entry().await? {
            let path = entry.path();
            // A concurrent write may rename or drop a file mid-scan
            let Ok(metadata) = entry.metadata().await else {
                continue;
            };
            let Ok(modified) = metadata.modified() else {
                continue;
            };
            if !metadata.is_file() {
                continue;
            }
            let age = now.duration_since(modified).unwrap_or_default();
            if path.extension() == Some(OsStr::new("partial")) {
                if age > partial_ttl {
                    remove(&path).await;
                }
                continue;
            }
            if age > self.max_age {
                remove(&path).await;
            } else {
                kept.push((modified, metadata.len(), path));
            }
        }
        kept.sort_by_key(|(modified, ..)| Reverse(*modified));
        let mut total: u64 = 0;
        for (_, len, path) in kept {
            total = total.saturating_add(len);
            if total > self.max_bytes {
                remove(&path).await;
            }
        }
        Ok(())
    }
}

async fn remove(path: &Path) {
    if let Err(error) = fs::remove_file(path).await {
        warn!(failure = %error.kind(), "Could not drop a cached Jira attachment");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use claims::{assert_none, assert_ok, assert_some};
    use reqwest::Url;
    use std::fs::File;
    use tempfile::{TempDir, tempdir};
    use wiremock::{
        Mock, MockServer, ResponseTemplate,
        matchers::{header, method, path},
    };

    /// `dev@example.com:test-token`, base64-encoded.
    const BASIC_AUTH: &str = "Basic ZGV2QGV4YW1wbGUuY29tOnRlc3QtdG9rZW4=";

    fn png(id: &str) -> Attachment {
        Attachment {
            id: id.to_owned(),
            filename: "shot.png".to_owned(),
            mime_type: "image/png".to_owned(),
            size: 3,
            url: String::new(),
        }
    }

    fn images(server: &MockServer, dir: &TempDir) -> AttachmentImages {
        let site = assert_ok!(Url::parse(&server.uri()));
        let client = assert_ok!(JiraClient::new(&site, "dev@example.com", "test-token"));
        AttachmentImages::new(client, dir.path().join("attachments"))
    }

    #[tokio::test]
    async fn downloads_once_then_serves_from_the_cache() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/rest/api/3/attachment/content/10001"))
            .and(header("authorization", BASIC_AUTH))
            .respond_with(ResponseTemplate::new(303).insert_header(
                "Location",
                format!("{}/file/media-1/binary?token=t", server.uri()).as_str(),
            ))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/file/media-1/binary"))
            .respond_with(ResponseTemplate::new(200).set_body_bytes(b"PNG".as_slice()))
            .expect(1)
            .mount(&server)
            .await;
        let dir = assert_ok!(tempdir());
        let images = images(&server, &dir);

        let first = assert_ok!(images.data_url(&png("10001")).await);
        let second = assert_ok!(images.data_url(&png("10001")).await);

        assert_eq!(first, "data:image/png;base64,UE5H");
        assert_eq!(second, first);
    }

    #[tokio::test]
    async fn a_failed_download_caches_nothing() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .respond_with(ResponseTemplate::new(404))
            .expect(2)
            .mount(&server)
            .await;
        let dir = assert_ok!(tempdir());
        let images = images(&server, &dir);

        for _ in 0..2 {
            assert!(images.data_url(&png("10001")).await.is_err());
        }
        assert_none!(images.cache.read("10001").await);
    }

    #[tokio::test]
    async fn pruning_drops_old_files_then_the_oldest_past_the_size_limit() {
        let dir = assert_ok!(tempdir());
        let cache = DiskCache {
            dir: dir.path().to_path_buf(),
            max_bytes: 10,
            max_age: Duration::from_hours(24),
        };
        let now = SystemTime::now();
        for (id, age_hours) in [("1", 48), ("2", 3), ("3", 2), ("4", 1)] {
            let path = assert_some!(cache.path(id));
            assert_ok!(std::fs::write(&path, b"12345"));
            let file = assert_ok!(File::options().write(true).open(&path));
            assert_ok!(file.set_modified(assert_some!(
                now.checked_sub(Duration::from_hours(age_hours))
            )));
        }

        assert_ok!(cache.prune().await);

        let mut left = assert_ok!(std::fs::read_dir(dir.path()))
            .filter_map(Result::ok)
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .collect::<Vec<_>>();
        left.sort();
        assert_eq!(left, ["3", "4"]);
    }

    #[tokio::test]
    async fn pruning_drops_stale_partials_and_spares_fresh_ones() {
        let dir = assert_ok!(tempdir());
        let cache = DiskCache {
            dir: dir.path().to_path_buf(),
            max_bytes: 1024,
            max_age: Duration::from_hours(24),
        };
        let now = SystemTime::now();
        let stale = dir.path().join("1.1-0.partial");
        let fresh = dir.path().join("2.1-1.partial");
        assert_ok!(std::fs::write(&stale, b"stale"));
        assert_ok!(std::fs::write(&fresh, b"fresh"));
        let stale_file = assert_ok!(File::options().write(true).open(&stale));
        assert_ok!(stale_file.set_modified(assert_some!(now.checked_sub(Duration::from_mins(10)))));

        assert_ok!(cache.prune().await);

        assert!(!stale.exists());
        assert!(fresh.exists());
    }

    #[test]
    fn only_attachment_ids_name_cache_files() {
        let cache = DiskCache {
            dir: PathBuf::from("/cache"),
            max_bytes: 0,
            max_age: Duration::ZERO,
        };
        assert_none!(cache.path("../tocca.sqlite3"));
        assert_none!(cache.path(""));
        assert_eq!(cache.path("10001"), Some(PathBuf::from("/cache/10001")));
    }
}
