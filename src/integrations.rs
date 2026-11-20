//! Radarr and Sonarr: learn a title's original language, and ask them to
//! rescan a folder after Alchemist replaces a file in it.
//!
//! Every call here is best effort. A failure is logged and treated as "no
//! information": the planner then keeps every audio language, and a missed
//! rescan is caught by Radarr/Sonarr's own periodic refresh.

use crate::config::{ArrConnection, IntegrationsConfig};
use serde::Deserialize;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::{Duration, Instant};
use tokio::sync::Mutex;

/// How long a fetched title list is reused before asking again.
const CACHE_TTL: Duration = Duration::from_secs(600);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(20);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum ArrKind {
    Radarr,
    Sonarr,
}

impl ArrKind {
    fn list_endpoint(self) -> &'static str {
        match self {
            Self::Radarr => "api/v3/movie",
            Self::Sonarr => "api/v3/series",
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
struct ArrTitle {
    id: i64,
    path: String,
    #[serde(rename = "originalLanguage")]
    original_language: Option<ArrLanguage>,
}

#[derive(Debug, Clone, Deserialize)]
struct ArrLanguage {
    name: Option<String>,
}

#[derive(Debug, Clone)]
struct CachedTitle {
    id: i64,
    /// The title folder as Alchemist sees it.
    local_path: PathBuf,
    original_language: Option<String>,
}

struct CacheEntry {
    fetched: Instant,
    titles: Vec<CachedTitle>,
}

fn cache() -> &'static Mutex<HashMap<ArrKind, CacheEntry>> {
    static CACHE: OnceLock<Mutex<HashMap<ArrKind, CacheEntry>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn client() -> Option<reqwest::Client> {
    reqwest::Client::builder()
        .timeout(REQUEST_TIMEOUT)
        .build()
        .ok()
}

/// Maps a path as Radarr/Sonarr report it to the path Alchemist sees.
fn to_local(connection: &ArrConnection, remote: &str) -> PathBuf {
    if let (Some(remote_root), Some(local_root)) = (&connection.remote_root, &connection.local_root)
    {
        let remote_root = remote_root.trim_end_matches('/');
        if let Some(rest) = remote.strip_prefix(remote_root) {
            return PathBuf::from(format!("{}{}", local_root.trim_end_matches('/'), rest));
        }
    }
    PathBuf::from(remote)
}

async fn titles(kind: ArrKind, connection: &ArrConnection) -> Option<Vec<CachedTitle>> {
    {
        let cache = cache().lock().await;
        if let Some(entry) = cache.get(&kind)
            && entry.fetched.elapsed() < CACHE_TTL
        {
            return Some(entry.titles.clone());
        }
    }

    let url = format!(
        "{}/{}",
        connection.url.trim_end_matches('/'),
        kind.list_endpoint()
    );
    let response = client()?
        .get(&url)
        .header("X-Api-Key", &connection.api_key)
        .send()
        .await;
    let fetched: Vec<ArrTitle> = match response {
        Ok(response) if response.status().is_success() => match response.json().await {
            Ok(list) => list,
            Err(err) => {
                tracing::warn!("{kind:?}: could not read the title list: {err}");
                return None;
            }
        },
        Ok(response) => {
            tracing::warn!(
                "{kind:?}: title list request returned {}",
                response.status()
            );
            return None;
        }
        Err(err) => {
            tracing::warn!("{kind:?}: title list request failed: {err}");
            return None;
        }
    };

    let titles: Vec<CachedTitle> = fetched
        .into_iter()
        .map(|title| CachedTitle {
            id: title.id,
            local_path: to_local(connection, &title.path),
            original_language: title
                .original_language
                .and_then(|language| language.name)
                .filter(|name| !name.trim().is_empty() && !name.eq_ignore_ascii_case("unknown"))
                .map(|name| crate::media::planner::normalize_language(&name)),
        })
        .collect();

    cache().lock().await.insert(
        kind,
        CacheEntry {
            fetched: Instant::now(),
            titles: titles.clone(),
        },
    );
    Some(titles)
}

/// The Radarr/Sonarr title whose folder contains `file`, trying Radarr first.
async fn title_for(
    integrations: &IntegrationsConfig,
    file: &Path,
) -> Option<(ArrKind, CachedTitle)> {
    for (kind, connection) in [
        (ArrKind::Radarr, integrations.radarr.as_ref()),
        (ArrKind::Sonarr, integrations.sonarr.as_ref()),
    ] {
        let Some(connection) = connection else {
            continue;
        };
        let Some(titles) = titles(kind, connection).await else {
            continue;
        };
        // The longest matching folder wins, in case folders nest.
        if let Some(title) = titles
            .into_iter()
            .filter(|title| file.starts_with(&title.local_path))
            .max_by_key(|title| title.local_path.as_os_str().len())
        {
            return Some((kind, title));
        }
    }
    None
}

/// ISO 639-2 code of the original language of the title `file` belongs to,
/// when Radarr or Sonarr knows it.
pub async fn original_language_for(
    integrations: &IntegrationsConfig,
    file: &Path,
) -> Option<String> {
    if integrations.radarr.is_none() && integrations.sonarr.is_none() {
        return None;
    }
    title_for(integrations, file)
        .await
        .and_then(|(_, title)| title.original_language)
}

/// Asks Radarr or Sonarr to rescan the title that owns `file`, so it picks up
/// the replaced file. Returns true when a rescan was queued.
pub async fn request_rescan(integrations: &IntegrationsConfig, file: &Path) -> bool {
    let Some((kind, title)) = title_for(integrations, file).await else {
        return false;
    };
    let connection = match kind {
        ArrKind::Radarr => integrations.radarr.as_ref(),
        ArrKind::Sonarr => integrations.sonarr.as_ref(),
    };
    let Some(connection) = connection else {
        return false;
    };
    let body = match kind {
        ArrKind::Radarr => serde_json::json!({ "name": "RefreshMovie", "movieIds": [title.id] }),
        ArrKind::Sonarr => serde_json::json!({ "name": "RefreshSeries", "seriesId": title.id }),
    };
    let url = format!("{}/api/v3/command", connection.url.trim_end_matches('/'));
    let Some(client) = client() else {
        return false;
    };
    match client
        .post(&url)
        .header("X-Api-Key", &connection.api_key)
        .json(&body)
        .send()
        .await
    {
        Ok(response) if response.status().is_success() => true,
        Ok(response) => {
            tracing::warn!("{kind:?}: rescan request returned {}", response.status());
            false
        }
        Err(err) => {
            tracing::warn!("{kind:?}: rescan request failed: {err}");
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remote_paths_map_to_local_roots() {
        let connection = ArrConnection {
            url: "http://radarr:7878".to_string(),
            api_key: "key".to_string(),
            remote_root: Some("/movies/".to_string()),
            local_root: Some("/media/movies".to_string()),
        };
        assert_eq!(
            to_local(&connection, "/movies/Toy Story (1995)"),
            PathBuf::from("/media/movies/Toy Story (1995)")
        );
        assert_eq!(
            to_local(&connection, "/elsewhere/Film"),
            PathBuf::from("/elsewhere/Film")
        );
    }
}
