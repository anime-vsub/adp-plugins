//! Anime47 — ani_dub wasm source plugin.
//!
//! Anime47/AnimeVui keeps catalogue browsing public but gates series details,
//! episode lists, streams and recommendations behind a login. Credentials are
//! configured in the plugin settings; this plugin authenticates through the
//! public login API and refreshes access tokens through the host HTTP
//! transport without opening a WebView.

pub mod auth;
pub mod mapping;

#[cfg(target_arch = "wasm32")]
mod plugin;

use std::sync::Arc;

use api::{
    AnimeWithEpisode, Filter, FilterKind, FilterValue, HomeFeed, HomeSection, HttpRequest,
    HttpResponse, HttpTransport, Listing, ListingKind, MediaCard, MediaDetail, MediaRef,
    PagedRequest, PluginError, ResolvedStream, Result, SearchPage, SearchQuery, ServerGroup,
    SortFilterDefault, SourcePlugin, StreamRequest, UserProfile,
};
use serde::{Deserialize, Serialize};

use auth::{
    fingerprint, AuthEnvironment, CachedSession, KEY_CACHED_SESSION, KEY_LOGIN, KEY_PASSWORD,
    KEY_REFRESH_FP, KEY_REFRESH_TOKEN,
};
use mapping::{EpisodesMapping, PostPage, SearchFilter};

pub const SOURCE_ID: &str = "anime47";
pub const SITE_BASE: &str = "https://anime47.best";
pub const API_BASE: &str = "https://animevui.com/api";

const CACHE_INFO_PREFIX: &str = "a47:info:";
const CACHE_EPS_PREFIX: &str = "a47:eps:";

const SORT_VALUES: &[&str] = &["latest", "oldest", "title", "rating", "views"];
const GATED_ACTIONS: &[&str] = &["get_update_detail", "resolve_stream", "get_recommendations"];

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct CachedEpisodes {
    groups: Vec<ServerGroup>,
    total_episodes: u32,
    playable_count: u32,
}

#[derive(Default, Debug, Clone)]
struct Params {
    sort: Option<String>,
    media_type: Option<String>,
    status: Option<String>,
    season: Option<String>,
    year: Option<String>,
    source_type: Option<String>,
    lang_subs: Option<String>,
    genres: Vec<String>,
}

impl Params {
    fn from_filters(filters: &[FilterValue]) -> Self {
        let mut params = Params::default();
        for filter in filters {
            match filter {
                FilterValue::Sort { index, .. } => {
                    if let Some(value) = usize::try_from(*index)
                        .ok()
                        .and_then(|index| SORT_VALUES.get(index))
                    {
                        params.sort = Some((*value).to_string());
                    }
                }
                FilterValue::Select { id, value } => {
                    let value = value.trim();
                    if value.is_empty() {
                        continue;
                    }
                    match id.as_str() {
                        "type" => params.media_type = Some(value.to_lowercase()),
                        "status" => params.status = Some(value.to_lowercase()),
                        "season" => params.season = Some(value.to_lowercase()),
                        "year" => params.year = Some(value.to_string()),
                        "source_type" => params.source_type = Some(value.to_string()),
                        "lang_subs" => params.lang_subs = Some(value.to_lowercase()),
                        _ => {}
                    }
                }
                FilterValue::MultiSelect { id, included, .. } if id == "genres" => {
                    params.genres = included
                        .iter()
                        .map(|value| value.trim().to_string())
                        .filter(|value| !value.is_empty())
                        .collect();
                }
                _ => {}
            }
        }
        params
    }

    fn query_string(&self, page: u32) -> String {
        let mut pairs: Vec<(&str, String)> = Vec::new();
        pairs.push(("page", page.max(1).to_string()));
        if let Some(sort) = &self.sort {
            pairs.push(("sort", sort.clone()));
        }
        if let Some(value) = &self.media_type {
            pairs.push(("type", value.clone()));
        }
        if let Some(value) = &self.status {
            pairs.push(("status", value.clone()));
        }
        if let Some(value) = &self.season {
            pairs.push(("season", value.clone()));
        }
        if let Some(value) = &self.year {
            pairs.push(("year", value.clone()));
        }
        if let Some(value) = &self.source_type {
            pairs.push(("source_type", value.clone()));
        }
        if let Some(value) = &self.lang_subs {
            pairs.push(("lang_subs", value.clone()));
        }
        if !self.genres.is_empty() {
            pairs.push(("genres", self.genres.join(",")));
        }
        let query = pairs
            .into_iter()
            .map(|(key, value)| format!("{key}={}", url_encode(&value)))
            .collect::<Vec<_>>()
            .join("&");
        format!("?{query}")
    }
}

pub struct Anime47Provider {
    transport: Box<dyn HttpTransport>,
    env: Arc<dyn AuthEnvironment>,
}

impl Anime47Provider {
    pub fn new(transport: Box<dyn HttpTransport>, env: Arc<dyn AuthEnvironment>) -> Self {
        Self { transport, env }
    }

    pub fn with_env<E: AuthEnvironment + 'static>(
        transport: Box<dyn HttpTransport>,
        env: E,
    ) -> Self {
        Self::new(transport, Arc::new(env))
    }

    // -----------------------------------------------------------------------
    // HTTP helpers
    // -----------------------------------------------------------------------

    fn public_get(&self, path: &str) -> Result<String> {
        let url = format!("{API_BASE}{path}");
        let request = HttpRequest::get(url.clone())
            .header("Accept", "application/json")
            .header("Origin", SITE_BASE)
            .header("Referer", format!("{SITE_BASE}/"))
            .timeout(20_000);
        let response = self.transport.send(request)?;
        if !response.is_success() {
            return Err(PluginError::HttpStatus {
                status: response.status,
                url,
            });
        }
        Ok(response.body)
    }

    fn bearer_get(&self, path: &str, access_token: &str) -> Result<HttpResponse> {
        let url = format!("{API_BASE}{path}");
        let request = HttpRequest::get(url)
            .header("Accept", "application/json")
            .header("Authorization", format!("Bearer {access_token}"))
            .header("Origin", SITE_BASE)
            .header("Referer", format!("{SITE_BASE}/"))
            .timeout(20_000);
        self.transport.send(request)
    }

    fn authenticated_get(&self, path: &str) -> Result<String> {
        let session = self.ensure_session()?;
        let first = self.bearer_get(path, &session.access_token)?;
        if first.status == 401 || is_private_mode(&first.body) {
            let fresh = self.force_refresh()?;
            let second = self.bearer_get(path, &fresh.access_token)?;
            if second.status == 401 || is_private_mode(&second.body) {
                let message = error_message(&second.body)
                    .unwrap_or_else(|| "login required to access this content".into());
                return Err(PluginError::AuthRequired(message));
            }
            if !second.is_success() {
                return Err(PluginError::HttpStatus {
                    status: second.status,
                    url: format!("{API_BASE}{path}"),
                });
            }
            return Ok(second.body);
        }
        if !first.is_success() {
            return Err(PluginError::HttpStatus {
                status: first.status,
                url: format!("{API_BASE}{path}"),
            });
        }
        Ok(first.body)
    }

    // -----------------------------------------------------------------------
    // Session management
    // -----------------------------------------------------------------------

    fn credentials(&self) -> Result<(String, String)> {
        let login = self
            .env
            .defaults_get(KEY_LOGIN)?
            .unwrap_or_default()
            .trim()
            .to_string();
        let password = self.env.defaults_get(KEY_PASSWORD)?.unwrap_or_default();
        if login.is_empty() || password.trim().is_empty() {
            let _ = self.clear_session();
            return Err(PluginError::AuthRequired(
                "Nhập tài khoản và mật khẩu Anime47 trong Cài đặt plugin".into(),
            ));
        }
        Ok((login, password))
    }

    fn credential_fingerprint(login: &str, password: &str) -> String {
        fingerprint(&format!("{login}\0{password}"))
    }

    fn cached_session(&self, credential_fp: &str) -> Option<CachedSession> {
        let raw = self.env.cache_get(KEY_CACHED_SESSION).ok().flatten()?;
        if raw.trim().is_empty() {
            return None;
        }
        let session: CachedSession = serde_json::from_str(&raw).ok()?;
        if session.credential_fp != credential_fp {
            return None;
        }
        if session.expires_at <= self.env.now_secs() + 30 {
            return None;
        }
        Some(session)
    }

    fn stored_refresh_token(&self, credential_fp: &str) -> Option<String> {
        let stored_fp = self.env.defaults_get(KEY_REFRESH_FP).ok().flatten()?;
        if stored_fp != credential_fp {
            return None;
        }
        self.env
            .defaults_get(KEY_REFRESH_TOKEN)
            .ok()
            .flatten()
            .map(|token| token.trim().to_string())
            .filter(|token| !token.is_empty())
    }

    fn store_session(&self, session: &CachedSession) -> Result<()> {
        let encoded = serde_json::to_string(session)
            .map_err(|error| PluginError::Internal(format!("session encode failed: {error}")))?;
        self.env.cache_set(KEY_CACHED_SESSION, &encoded)?;
        if !session.refresh_token.trim().is_empty() {
            self.env
                .defaults_set(KEY_REFRESH_TOKEN, &session.refresh_token)?;
            self.env
                .defaults_set(KEY_REFRESH_FP, &session.credential_fp)?;
        } else {
            self.env.defaults_delete(KEY_REFRESH_TOKEN)?;
            self.env.defaults_delete(KEY_REFRESH_FP)?;
        }
        Ok(())
    }

    fn clear_session(&self) -> Result<()> {
        self.env.cache_delete(KEY_CACHED_SESSION)?;
        self.env.defaults_delete(KEY_REFRESH_TOKEN)?;
        self.env.defaults_delete(KEY_REFRESH_FP)
    }

    fn ensure_session(&self) -> Result<CachedSession> {
        let (login, password) = self.credentials()?;
        let credential_fp = Self::credential_fingerprint(&login, &password);
        if let Some(session) = self.cached_session(&credential_fp) {
            return Ok(session);
        }
        if let Some(token) = self.stored_refresh_token(&credential_fp) {
            match self.refresh_token(&token, &credential_fp) {
                Ok(session) => return Ok(session),
                Err(PluginError::AuthRequired(_)) => {}
                Err(error) => return Err(error),
            }
        }
        self.login_with_credentials(&login, &password, &credential_fp)
    }

    fn force_refresh(&self) -> Result<CachedSession> {
        let (login, password) = self.credentials()?;
        let credential_fp = Self::credential_fingerprint(&login, &password);
        if let Some(token) = self.stored_refresh_token(&credential_fp) {
            match self.refresh_token(&token, &credential_fp) {
                Ok(session) => return Ok(session),
                Err(PluginError::AuthRequired(_)) => {}
                Err(error) => return Err(error),
            }
        }
        self.login_with_credentials(&login, &password, &credential_fp)
    }

    fn login_with_credentials(
        &self,
        login: &str,
        password: &str,
        credential_fp: &str,
    ) -> Result<CachedSession> {
        let url = format!("{API_BASE}/auth/login");
        let body = serde_json::json!({
            "login": login,
            "password": password,
            "remember": true,
        })
        .to_string();
        let request = HttpRequest::with_method(url.clone(), api::HttpMethod::Post)
            .header("Accept", "application/json")
            .header("Content-Type", "application/json")
            .header("Origin", SITE_BASE)
            .header("Referer", format!("{SITE_BASE}/"))
            .body(body)
            .timeout(20_000);
        let response = self.transport.send(request)?;
        let value: serde_json::Value =
            serde_json::from_str(response.body.trim()).unwrap_or(serde_json::Value::Null);
        let message = error_message(&response.body);

        if response.status == 401 || response.status == 403 {
            let reason = message.unwrap_or_else(|| "Sai tài khoản hoặc mật khẩu Anime47".into());
            let _ = self.clear_session();
            return Err(PluginError::AuthRequired(reason));
        }
        if !response.is_success() {
            return Err(PluginError::HttpStatus {
                status: response.status,
                url,
            });
        }
        if is_private_mode(&response.body)
            || value.get("success").and_then(serde_json::Value::as_bool) == Some(false)
        {
            let reason = message.unwrap_or_else(|| "Đăng nhập Anime47 thất bại".into());
            let _ = self.clear_session();
            return Err(PluginError::AuthRequired(reason));
        }

        let payload = value
            .get("data")
            .filter(|data| data.is_object())
            .unwrap_or(&value);
        let access_token = payload
            .get("access_token")
            .and_then(serde_json::Value::as_str)
            .map(str::trim)
            .filter(|token| !token.is_empty())
            .map(str::to_string)
            .ok_or_else(|| PluginError::Parse("login response has no access_token".into()))?;
        let refresh_token = payload
            .get("refresh_token")
            .and_then(serde_json::Value::as_str)
            .map(str::trim)
            .unwrap_or_default()
            .to_string();
        let expires_in = payload
            .get("expires_in")
            .and_then(|value| {
                value
                    .as_i64()
                    .or_else(|| value.as_f64().map(|number| number as i64))
                    .or_else(|| value.as_str().and_then(|text| text.parse().ok()))
            })
            .filter(|seconds| *seconds > 0)
            .unwrap_or(3600);
        let user = parse_user(payload.get("user"));
        let session = CachedSession {
            access_token,
            expires_at: self.env.now_secs() + expires_in,
            refresh_token,
            credential_fp: credential_fp.to_string(),
            user,
        };
        self.store_session(&session)?;
        Ok(session)
    }

    fn refresh_token(&self, refresh_token: &str, credential_fp: &str) -> Result<CachedSession> {
        let url = format!("{API_BASE}/auth/refresh-token");
        let body = serde_json::json!({ "refresh_token": refresh_token }).to_string();
        let request = HttpRequest::with_method(url, api::HttpMethod::Post)
            .header("Accept", "application/json")
            .header("Content-Type", "application/json")
            .header("Origin", SITE_BASE)
            .header("Referer", format!("{SITE_BASE}/"))
            .body(body)
            .timeout(20_000);
        let response = self.transport.send(request)?;
        let value: serde_json::Value =
            serde_json::from_str(response.body.trim()).unwrap_or(serde_json::Value::Null);
        let message = error_message(&response.body);

        if response.status == 401 || response.status == 403 {
            let reason = message.unwrap_or_else(|| "session expired, sign in again".into());
            let _ = self.clear_session();
            return Err(PluginError::AuthRequired(reason));
        }
        if !response.is_success() {
            return Err(PluginError::HttpStatus {
                status: response.status,
                url: format!("{API_BASE}/auth/refresh-token"),
            });
        }
        if is_private_mode(&response.body)
            || value.get("success").and_then(serde_json::Value::as_bool) == Some(false)
        {
            let reason = message.unwrap_or_else(|| "session expired, sign in again".into());
            let _ = self.clear_session();
            return Err(PluginError::AuthRequired(reason));
        }

        let payload = value
            .get("data")
            .filter(|data| data.is_object())
            .unwrap_or(&value);
        let access_token = payload
            .get("access_token")
            .and_then(serde_json::Value::as_str)
            .map(str::trim)
            .filter(|token| !token.is_empty())
            .map(str::to_string)
            .ok_or_else(|| {
                PluginError::Parse("refresh-token response has no access_token".into())
            })?;
        let expires_in = payload
            .get("expires_in")
            .and_then(|value| {
                value
                    .as_i64()
                    .or_else(|| value.as_f64().map(|number| number as i64))
                    .or_else(|| value.as_str().and_then(|text| text.parse().ok()))
            })
            .filter(|seconds| *seconds > 0)
            .unwrap_or(900);
        let user = parse_user(payload.get("user"));
        let session = CachedSession {
            access_token,
            expires_at: self.env.now_secs() + expires_in,
            refresh_token: refresh_token.to_string(),
            credential_fp: credential_fp.to_string(),
            user,
        };
        self.store_session(&session)?;
        Ok(session)
    }

    // -----------------------------------------------------------------------
    // Cached API resources
    // -----------------------------------------------------------------------

    fn cached_info(&self, id: &str) -> Option<MediaDetail> {
        let raw = self
            .env
            .cache_get(&format!("{CACHE_INFO_PREFIX}{id}"))
            .ok()
            .flatten()?;
        if raw.trim().is_empty() {
            return None;
        }
        serde_json::from_str(&raw).ok()
    }

    fn remember_info(&self, detail: &MediaDetail) {
        if let Ok(encoded) = serde_json::to_string(detail) {
            let _ = self
                .env
                .cache_set(&format!("{CACHE_INFO_PREFIX}{}", detail.card.id), &encoded);
        }
    }

    fn fetch_info(&self, id: &str, fallback_url: &str) -> Result<MediaDetail> {
        let body = self.authenticated_get(&format!("/anime/info/{id}"))?;
        let detail = mapping::map_info_detail(&body, id, fallback_url)?;
        self.remember_info(&detail);
        Ok(detail)
    }

    fn cached_episodes(&self, id: &str) -> Option<CachedEpisodes> {
        let raw = self
            .env
            .cache_get(&format!("{CACHE_EPS_PREFIX}{id}"))
            .ok()
            .flatten()?;
        if raw.trim().is_empty() {
            return None;
        }
        serde_json::from_str(&raw).ok()
    }

    fn remember_episodes(&self, id: &str, episodes: &CachedEpisodes) {
        if let Ok(encoded) = serde_json::to_string(episodes) {
            let _ = self
                .env
                .cache_set(&format!("{CACHE_EPS_PREFIX}{id}"), &encoded);
        }
    }

    fn fetch_episodes(&self, id: &str) -> Result<CachedEpisodes> {
        let body = self.authenticated_get(&format!("/anime/{id}/episodes"))?;
        let mapping: EpisodesMapping = mapping::map_episode_groups(&body)?;
        let cached = CachedEpisodes {
            groups: mapping.groups,
            total_episodes: mapping.total_episodes,
            playable_count: mapping.playable_count,
        };
        self.remember_episodes(id, &cached);
        Ok(cached)
    }

    fn episodes_for(&self, id: &str, force: bool) -> Result<CachedEpisodes> {
        if !force {
            if let Some(cached) = self.cached_episodes(id) {
                return Ok(cached);
            }
        }
        self.fetch_episodes(id)
    }

    // -----------------------------------------------------------------------
    // Home / search / filter helpers
    // -----------------------------------------------------------------------

    fn home_cards(
        &self,
        path: &str,
        map: fn(&str) -> Result<Vec<MediaCard>>,
    ) -> Option<Vec<MediaCard>> {
        let body = self.public_get(path).ok()?;
        let cards = map(&body).ok()?;
        if cards.is_empty() {
            None
        } else {
            Some(cards)
        }
    }

    fn home_episodes(
        &self,
        path: &str,
        map: fn(&str) -> Result<Vec<AnimeWithEpisode>>,
    ) -> Option<Vec<AnimeWithEpisode>> {
        let body = self.public_get(path).ok()?;
        let entries = map(&body).ok()?;
        if entries.is_empty() {
            None
        } else {
            Some(entries)
        }
    }

    fn filter_page(&self, params: &Params, page: u32) -> Result<PostPage> {
        let path = format!("/anime/filter{}", params.query_string(page));
        let body = self.public_get(&path)?;
        mapping::map_filter_posts(&body)
    }

    fn listing_params(id: &str) -> (Params, &'static str) {
        let mut params = Params::default();
        let name = match id {
            "popular" => {
                params.sort = Some("views".into());
                "Xem nhiều"
            }
            "top-rated" => {
                params.sort = Some("rating".into());
                "Đánh giá cao"
            }
            "ongoing" => {
                params.status = Some("ongoing".into());
                "Đang chiếu"
            }
            "completed" => {
                params.status = Some("completed".into());
                "Hoàn thành"
            }
            "upcoming" => {
                params.status = Some("upcoming".into());
                "Sắp chiếu"
            }
            "movies" => {
                params.media_type = Some("movie".into());
                "Anime Movie"
            }
            _ => {
                params.sort = Some("latest".into());
                "Mới cập nhật"
            }
        };
        (params, name)
    }

    fn year_options(&self) -> Vec<String> {
        let now = self.env.now_secs().max(0) as u64;
        // Approximate current year; the exact boundary is not important for a
        // release-year dropdown.
        let current = 1970 + now / 31_556_952;
        (1950..=current + 1)
            .rev()
            .map(|year| year.to_string())
            .collect()
    }
}

// ---------------------------------------------------------------------------
// SourcePlugin implementation
// ---------------------------------------------------------------------------

impl SourcePlugin for Anime47Provider {
    fn get_home(&self) -> Result<HomeFeed> {
        let mut sections = Vec::new();

        if let Some(cards) = self.home_cards("/home-page/hero-section", mapping::map_hero_cards) {
            sections.push(HomeSection::big_scroller("hero", "Nổi bật", cards));
        }

        if let Some(cards) =
            self.home_cards("/home-page/trending-carousel", mapping::map_trending_cards)
        {
            sections.push(HomeSection::anime_list(
                "trending",
                "Đang thịnh hành",
                cards,
                true,
                Some(6),
            ));
        }

        if let Some(entries) = self.home_episodes(
            "/home-page/latest-episode-posts",
            mapping::map_latest_episodes,
        ) {
            sections.push(HomeSection::anime_episode_list(
                "latest-episodes",
                "Tập mới nhất",
                entries,
                Some(12),
            ));
        }

        for (path, id, title) in [
            ("/home-page/top-airing", "top-airing", "Đang chiếu nổi bật"),
            ("/home-page/most-popular", "most-popular", "Phổ biến"),
            ("/home-page/most-liked", "most-liked", "Yêu thích"),
        ] {
            if let Some(cards) = self.home_cards(path, mapping::map_latest_cards) {
                sections.push(HomeSection::scroller(id, title, cards));
            }
        }

        if let Some(cards) =
            self.home_cards("/home-page/latest-completed", mapping::map_latest_cards)
        {
            sections.push(HomeSection::scroller(
                "latest-completed",
                "Hoàn thành gần đây",
                cards,
            ));
        }

        if let Some(cards) = self.home_cards("/home-page/upcoming", mapping::map_latest_cards) {
            sections.push(HomeSection::scroller("upcoming", "Sắp chiếu", cards));
        }

        if let Some(cards) =
            self.home_cards("/home-page/im-feeling-lucky", mapping::map_latest_cards)
        {
            sections.push(HomeSection::scroller("lucky", "Thử vận may", cards));
        }

        Ok(HomeFeed {
            title: Some("Anime47".into()),
            generated_at_ms: Some(self.env.now_secs().saturating_mul(1000)),
            sections,
        })
    }

    fn search(&self, query: SearchQuery) -> Result<SearchPage> {
        let text = query.text.trim().to_string();
        let params = Params::from_filters(&query.filters);
        let page = query.page.page.max(1);
        if text.is_empty() {
            let mapped = self.filter_page(&params, page)?;
            return Ok(SearchPage {
                query: text,
                items: mapped.items,
                has_more: mapped.has_more,
            });
        }

        let keyword = url_encode(&text);
        let body = self.public_get(&format!("/search/full/?keyword={keyword}&page={page}"))?;
        let filter = SearchFilter {
            media_type: params.media_type.clone(),
            status: params.status.clone(),
            year: params.year.as_deref().and_then(|year| year.parse().ok()),
            genres: params.genres.clone(),
        };
        let mapped = mapping::map_search_results(&body, &text, &filter)?;
        Ok(SearchPage {
            query: text,
            items: mapped.items,
            has_more: mapped.has_more,
        })
    }

    fn get_update_detail(
        &self,
        media: MediaRef,
        update_details: bool,
        update_episodes: bool,
    ) -> Result<MediaDetail> {
        let id = mapping::resolve_media_id(&media)
            .ok_or_else(|| PluginError::NotFound("media id".into()))?;
        let fallback_url = if media.url.trim().is_empty() {
            format!("{SITE_BASE}/phim/x/m{id}.html")
        } else {
            media.url.clone()
        };

        let mut detail = if update_details {
            self.fetch_info(&id, &fallback_url)?
        } else if let Some(cached) = self.cached_info(&id) {
            cached
        } else {
            self.fetch_info(&id, &fallback_url)?
        };

        let episodes = if update_episodes {
            self.episodes_for(&id, true)?
        } else {
            self.cached_episodes(&id).unwrap_or_default()
        };
        detail.groups = episodes.groups;
        detail.playable_episode_count = episodes.playable_count;
        if episodes.total_episodes > 0 {
            let total = detail
                .episode_count
                .unwrap_or(0)
                .max(episodes.total_episodes);
            detail.episode_count = Some(total);
            detail.card.episode_count = Some(total);
        }
        Ok(detail)
    }

    fn resolve_stream(&self, request: StreamRequest) -> Result<ResolvedStream> {
        let id = mapping::resolve_media_id(&request.media)
            .ok_or_else(|| PluginError::NotFound("media id".into()))?;
        let episodes = self.episodes_for(&id, false)?;
        let group = episodes
            .groups
            .get(request.group_index as usize)
            .ok_or_else(|| PluginError::NotFound("server group".into()))?;
        let episode = group
            .episodes
            .get(request.episode_index as usize)
            .ok_or_else(|| PluginError::NotFound("episode".into()))?;
        let episode_id = episode
            .key
            .clone()
            .filter(|key| !key.trim().is_empty())
            .or_else(|| {
                episode
                    .url
                    .as_deref()
                    .and_then(mapping::episode_id_from_url)
            })
            .ok_or_else(|| PluginError::NotFound("episode id".into()))?;

        let body = self.authenticated_get(&format!("/anime/watch/episode/{episode_id}"))?;
        let parsed = mapping::map_watch(&body)?;
        let fallback_label = episode
            .episode_number
            .clone()
            .filter(|value| !value.trim().is_empty())
            .unwrap_or_else(|| episode.label.clone());
        let episode_number = episode
            .episode_number
            .clone()
            .unwrap_or_else(|| episode.label.clone());
        mapping::resolve_stream_from_watch(parsed, &fallback_label, &group.label, &episode_number)
    }

    fn get_recommendations(&self, media: MediaRef, limit: u32) -> Result<Vec<MediaCard>> {
        if limit == 0 {
            return Ok(Vec::new());
        }
        let id = mapping::resolve_media_id(&media)
            .ok_or_else(|| PluginError::NotFound("media id".into()))?;
        let body =
            self.authenticated_get(&format!("/anime/info/{id}/recommendations?limit={limit}"))?;
        mapping::map_recommendations(&body, &id, limit)
    }

    fn get_listings(&self) -> Result<Vec<Listing>> {
        let listings = [
            ("latest", "Mới cập nhật"),
            ("popular", "Xem nhiều"),
            ("top-rated", "Đánh giá cao"),
            ("ongoing", "Đang chiếu"),
            ("completed", "Hoàn thành"),
            ("upcoming", "Sắp chiếu"),
            ("movies", "Anime Movie"),
        ]
        .into_iter()
        .map(|(id, name)| Listing {
            id: id.to_string(),
            name: name.to_string(),
            kind: ListingKind::Default,
        })
        .collect();
        Ok(listings)
    }

    fn get_listing(&self, listing: Listing, page: PagedRequest) -> Result<SearchPage> {
        let (params, fallback_name) = Self::listing_params(&listing.id);
        let mapped = self.filter_page(&params, page.page.max(1))?;
        let query = if listing.name.trim().is_empty() {
            fallback_name.to_string()
        } else {
            listing.name
        };
        Ok(SearchPage {
            query,
            items: mapped.items,
            has_more: mapped.has_more,
        })
    }

    fn get_filters(&self) -> Result<Vec<Filter>> {
        let mut filters = Vec::new();
        if let Ok(body) = self.public_get("/genres") {
            if let Ok(genres) = mapping::map_genres(&body) {
                if !genres.is_empty() {
                    let options = genres.iter().map(|genre| genre.name.clone()).collect();
                    let ids = genres.iter().map(|genre| genre.id.clone()).collect();
                    filters.push(Filter {
                        id: "genres".into(),
                        title: Some("Thể loại".into()),
                        hide_from_header: Some(true),
                        kind: FilterKind::MultiSelect {
                            is_genre: true,
                            can_exclude: false,
                            uses_tag_style: true,
                            options,
                            ids: Some(ids),
                            default_included: Some(Vec::new()),
                            default_excluded: Some(Vec::new()),
                        },
                    });
                }
            }
        }

        filters.push(Filter {
            id: "sort".into(),
            title: Some("Sắp xếp".into()),
            hide_from_header: None,
            kind: FilterKind::Sort {
                can_ascend: false,
                options: vec![
                    "Mới nhất".into(),
                    "Cũ nhất".into(),
                    "Tên A-Z".into(),
                    "Đánh giá".into(),
                    "Lượt xem".into(),
                ],
                default: Some(SortFilterDefault {
                    index: 0,
                    ascending: false,
                }),
            },
        });

        let select =
            |id: &str, title: &str, entries: Vec<(&str, &str)>, hide: Option<bool>| -> Filter {
                let options = entries
                    .iter()
                    .map(|(label, _)| (*label).to_string())
                    .collect();
                let ids = entries
                    .iter()
                    .map(|(_, value)| (*value).to_string())
                    .collect();
                Filter {
                    id: id.into(),
                    title: Some(title.into()),
                    hide_from_header: hide,
                    kind: FilterKind::Select {
                        is_genre: false,
                        uses_tag_style: false,
                        options,
                        ids: Some(ids),
                        default: Some(String::new()),
                    },
                }
            };

        filters.push(select(
            "type",
            "Loại",
            vec![
                ("Tất cả", ""),
                ("TV", "tv"),
                ("Movie", "movie"),
                ("OVA", "ova"),
                ("ONA", "ona"),
                ("Special", "special"),
            ],
            None,
        ));
        filters.push(select(
            "status",
            "Trạng thái",
            vec![
                ("Tất cả", ""),
                ("Đang chiếu", "ongoing"),
                ("Hoàn thành", "completed"),
                ("Sắp chiếu", "upcoming"),
            ],
            None,
        ));
        filters.push(select(
            "season",
            "Mùa",
            vec![
                ("Tất cả", ""),
                ("Xuân", "spring"),
                ("Hạ", "summer"),
                ("Thu", "fall"),
                ("Đông", "winter"),
            ],
            None,
        ));
        let mut year_entries: Vec<(&str, &str)> = Vec::new();
        let years = self.year_options();
        year_entries.push(("Tất cả", ""));
        for year in &years {
            year_entries.push((year.as_str(), year.as_str()));
        }
        filters.push(select("year", "Năm", year_entries, Some(true)));
        filters.push(select(
            "source_type",
            "Chất lượng/Nguồn",
            vec![
                ("Tất cả", ""),
                ("Bluray", "Bluray"),
                ("Web-DL", "Web-DL"),
                ("Uncen", "Uncen"),
                ("Eng Dub", "Eng Dub"),
                ("Dual Audio", "Dual Audio"),
                ("Dub/Sub", "Dub/Sub"),
                ("Recap", "Recap"),
            ],
            Some(true),
        ));
        filters.push(select(
            "lang_subs",
            "Phụ đề",
            vec![
                ("Tất cả", ""),
                ("Vi (Tiếng Việt)", "vi"),
                ("En (English)", "en"),
                ("Ja (日本語)", "ja"),
            ],
            Some(true),
        ));

        Ok(filters)
    }

    fn get_user(&self) -> Result<UserProfile> {
        let session = self.ensure_session()?;
        Ok(session.user)
    }

    fn check_permission(&self, action: &str) -> Result<()> {
        if GATED_ACTIONS.contains(&action) {
            self.ensure_session().map(|_| ())
        } else {
            Ok(())
        }
    }
}

// ---------------------------------------------------------------------------
// Small parsing helpers
// ---------------------------------------------------------------------------

fn url_encode(input: &str) -> String {
    let mut encoded = String::with_capacity(input.len());
    for byte in input.as_bytes() {
        match *byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                encoded.push(*byte as char)
            }
            _ => encoded.push_str(&format!("%{byte:02X}")),
        }
    }
    encoded
}

fn is_private_mode(body: &str) -> bool {
    let Ok(value) = serde_json::from_str::<serde_json::Value>(body.trim()) else {
        return false;
    };
    if value
        .get("code")
        .and_then(serde_json::Value::as_str)
        .is_some_and(|code| code.eq_ignore_ascii_case("PRIVATE_MODE"))
    {
        return true;
    }
    if value.get("success").and_then(serde_json::Value::as_bool) == Some(false) {
        if let Some(message) = value.get("message").and_then(serde_json::Value::as_str) {
            let lower = message.to_lowercase();
            if lower.contains("đăng nhập") || lower.contains("dang nhap") {
                return true;
            }
        }
    }
    false
}

fn error_message(body: &str) -> Option<String> {
    let value: serde_json::Value = serde_json::from_str(body.trim()).ok()?;
    for key in ["message", "error", "detail"] {
        if let Some(message) = value
            .get(key)
            .and_then(serde_json::Value::as_str)
            .map(str::trim)
            .filter(|message| !message.is_empty())
        {
            return Some(message.to_string());
        }
    }
    None
}

fn parse_user(user: Option<&serde_json::Value>) -> UserProfile {
    let Some(user) = user else {
        return UserProfile {
            name: "Anime47".into(),
            avatar: None,
        };
    };
    if let Some(text) = user.as_str().map(str::trim).filter(|text| !text.is_empty()) {
        return UserProfile {
            name: text.to_string(),
            avatar: None,
        };
    }
    let text_field = |keys: &[&str]| -> Option<String> {
        keys.iter().find_map(|key| {
            user.get(*key)
                .and_then(serde_json::Value::as_str)
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .map(str::to_string)
        })
    };
    let name = text_field(&["name", "fullname", "display_name", "username", "email"])
        .unwrap_or_else(|| "Anime47".into());
    let avatar = text_field(&["avatar", "avatar_url", "picture", "profile_picture"]);
    UserProfile {
        name,
        avatar: Some(avatar.unwrap_or_default()).filter(|value| !value.is_empty()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::sync::Mutex;

    use api::FilterKind;
    use auth::MemoryEnvironment;

    #[derive(Default)]
    struct MockTransport {
        routes: Mutex<HashMap<String, Vec<HttpResponse>>>,
        requests: Mutex<Vec<HttpRequest>>,
    }

    struct SharedTransport(Arc<MockTransport>);

    impl HttpTransport for SharedTransport {
        fn send(&self, request: HttpRequest) -> Result<HttpResponse> {
            self.0.send(request)
        }
    }

    impl MockTransport {
        fn new() -> Self {
            Self::default()
        }

        fn push(&self, url: impl Into<String>, status: u16, body: impl Into<String>) {
            self.routes
                .lock()
                .unwrap()
                .entry(url.into())
                .or_default()
                .push(HttpResponse {
                    status,
                    headers: Vec::new(),
                    body: body.into(),
                    final_url: String::new(),
                });
        }
    }

    impl HttpTransport for MockTransport {
        fn send(&self, request: HttpRequest) -> Result<HttpResponse> {
            self.requests.lock().unwrap().push(request.clone());
            let mut routes = self.routes.lock().unwrap();
            let list = routes
                .get_mut(&request.url)
                .ok_or_else(|| PluginError::Network(format!("unmocked request {}", request.url)))?;
            if list.is_empty() {
                return Err(PluginError::Network(format!(
                    "unmocked request {}",
                    request.url
                )));
            }
            Ok(list.remove(0))
        }
    }

    fn fixture(name: &str) -> String {
        std::fs::read_to_string(format!(
            "{}/tests/fixtures/{name}",
            env!("CARGO_MANIFEST_DIR")
        ))
        .expect("fixture exists")
    }

    fn provider(
        transport: Arc<MockTransport>,
        env: MemoryEnvironment,
    ) -> (Anime47Provider, Arc<MemoryEnvironment>) {
        let env = Arc::new(env);
        let env_dyn: Arc<dyn AuthEnvironment> = env.clone();
        (
            Anime47Provider::new(Box::new(SharedTransport(transport)), env_dyn),
            env,
        )
    }

    const LOGIN_URL: &str = "https://animevui.com/api/auth/login";
    const REFRESH_URL: &str = "https://animevui.com/api/auth/refresh-token";

    fn login_env() -> MemoryEnvironment {
        let env = MemoryEnvironment::new();
        env.set_setting(KEY_LOGIN, "tester@example.test");
        env.set_setting(KEY_PASSWORD, "test-password");
        env.set_now_secs(1_700_000_000);
        env
    }

    fn seed_login(transport: &MockTransport, access: &str, refresh: &str, name: &str) {
        transport.push(
            LOGIN_URL,
            200,
            serde_json::json!({
                "access_token": access,
                "refresh_token": refresh,
                "token_type": "bearer",
                "expires_in": 3600,
                "user": {
                    "id": 42,
                    "name": name,
                    "avatar": "https://example.test/avatar.png"
                }
            })
            .to_string(),
        );
    }

    fn seed_refresh(transport: &MockTransport, token: &str) {
        transport.push(
            REFRESH_URL,
            200,
            serde_json::json!({
                "access_token": token,
                "token_type": "bearer",
                "expires_in": 3600,
                "user": {
                    "id": 42,
                    "name": "Tester",
                    "avatar": "https://example.test/avatar.png"
                }
            })
            .to_string(),
        );
    }

    #[test]
    fn public_home_search_filters_and_listings() {
        let transport = Arc::new(MockTransport::new());
        transport.push(
            "https://animevui.com/api/home-page/hero-section",
            200,
            fixture("hero.json"),
        );
        transport.push(
            "https://animevui.com/api/home-page/trending-carousel",
            200,
            fixture("trending.json"),
        );
        transport.push(
            "https://animevui.com/api/home-page/latest-episode-posts",
            200,
            fixture("latesteps.json"),
        );
        transport.push(
            "https://animevui.com/api/home-page/top-airing",
            200,
            fixture("topairing.json"),
        );
        transport.push(
            "https://animevui.com/api/home-page/most-popular",
            200,
            fixture("mostpopular.json"),
        );
        transport.push(
            "https://animevui.com/api/home-page/most-liked",
            200,
            fixture("mostliked.json"),
        );
        transport.push(
            "https://animevui.com/api/home-page/latest-completed",
            200,
            fixture("latestcompleted.json"),
        );
        transport.push(
            "https://animevui.com/api/home-page/upcoming",
            200,
            fixture("upcoming.json"),
        );
        transport.push(
            "https://animevui.com/api/home-page/im-feeling-lucky",
            200,
            fixture("lucky.json"),
        );
        transport.push(
            "https://animevui.com/api/search/full/?keyword=naruto&page=1",
            200,
            fixture("searchnaruto.json"),
        );
        transport.push(
            "https://animevui.com/api/anime/filter?page=1&sort=views&type=movie",
            200,
            fixture("filter1.json"),
        );
        transport.push(
            "https://animevui.com/api/genres",
            200,
            fixture("genres.json"),
        );
        let (provider, env) = provider(transport, MemoryEnvironment::new());

        let home = provider.get_home().expect("home");
        assert!(home.sections.len() >= 5);
        assert_eq!(home.sections[0].layout.as_deref(), Some("big_scroller"));
        assert!(home.sections.iter().any(|s| s.id == "trending"));

        let search = provider
            .search(SearchQuery {
                text: "naruto".into(),
                page: PagedRequest {
                    page: 1,
                    per_page: 24,
                },
                filters: vec![],
            })
            .expect("search");
        assert_eq!(search.query, "naruto");
        assert!(!search.items.is_empty());

        let filtered = provider
            .search(SearchQuery {
                text: String::new(),
                page: PagedRequest {
                    page: 1,
                    per_page: 24,
                },
                filters: vec![
                    FilterValue::Sort {
                        id: "sort".into(),
                        index: 4,
                        ascending: false,
                    },
                    FilterValue::Select {
                        id: "type".into(),
                        value: "movie".into(),
                    },
                ],
            })
            .expect("filter");
        assert!(!filtered.items.is_empty());

        let filters = provider.get_filters().expect("filters");
        assert_eq!(filters[0].id, "genres");
        let sort = filters.iter().find(|f| f.id == "sort").unwrap();
        assert!(matches!(sort.kind, FilterKind::Sort { .. }));
        assert!(env.cached_session_json().is_none());

        let listings = provider.get_listings().expect("listings");
        assert!(listings.iter().any(|l| l.id == "latest"));
    }

    #[test]
    fn auth_detail_episodes_stream_and_recommendations() {
        let transport = Arc::new(MockTransport::new());
        seed_login(&transport, "access-1", "refresh-token-1", "Tester");
        transport.push(
            "https://animevui.com/api/anime/info/7667",
            200,
            fixture("info7667.json"),
        );
        transport.push(
            "https://animevui.com/api/anime/7667/episodes",
            200,
            fixture("eps7667.json"),
        );
        transport.push(
            "https://animevui.com/api/anime/watch/episode/83053",
            200,
            fixture("watch83053.json"),
        );
        transport.push(
            "https://animevui.com/api/anime/info/7667/recommendations?limit=12",
            200,
            fixture("rec7667.json"),
        );
        let env = login_env();
        let (provider, env) = provider(transport.clone(), env);

        provider.check_permission("get_home").expect("public");
        provider
            .check_permission("get_update_detail")
            .expect("auth");

        let detail = provider
            .get_update_detail(
                MediaRef {
                    id: "7667".into(),
                    url: "https://anime47.best/phim/one-piece/m7667.html".into(),
                },
                true,
                true,
            )
            .expect("detail");
        assert_eq!(detail.card.id, "7667");
        assert_eq!(detail.card.title, "One Piece");
        assert_eq!(detail.card.rating, Some(9.0));
        assert_eq!(detail.episode_count, Some(1180));
        assert_eq!(detail.groups.len(), 1);
        assert_eq!(detail.groups[0].episodes.len(), 1180);
        assert_eq!(detail.groups[0].episodes[0].key.as_deref(), Some("83053"));
        assert!(env.cached_session_json().is_some());
        assert_eq!(
            env.default_value(KEY_REFRESH_TOKEN).as_deref(),
            Some("refresh-token-1")
        );

        let stream = provider
            .resolve_stream(StreamRequest {
                media: detail.into_ref(),
                season: None,
                group_index: 0,
                episode_index: 0,
            })
            .expect("stream");
        assert_eq!(stream.group_label, "Vietsub");
        assert_eq!(stream.episode_label, "0001");
        assert_eq!(stream.source.kind, api::StreamKind::Hls);
        assert_eq!(stream.source.quality.as_deref(), Some("1080p"));
        assert_eq!(
            stream.source.intro,
            Some(api::TimeRange {
                start_ms: 28_780,
                end_ms: 118_780
            })
        );
        let subtitles = stream.source.subtitles.expect("subtitles");
        assert_eq!(subtitles.len(), 5);
        assert!(subtitles
            .iter()
            .any(|s| s.language == "vi" && s.label.as_deref() == Some("Tiếng Việt")));
        assert!(subtitles.iter().any(|s| s.language == "en"));

        let recs = provider
            .get_recommendations(
                MediaRef {
                    id: "7667".into(),
                    url: String::new(),
                },
                12,
            )
            .expect("recs");
        assert!(!recs.is_empty());
        assert!(recs.iter().all(|card| card.id != "7667"));
        assert!(recs.len() <= 12);
    }

    #[test]
    fn refresh_retries_after_private_mode_and_encodes_user() {
        let transport = Arc::new(MockTransport::new());
        seed_login(&transport, "access-1", "refresh-token-1", "Tester");
        seed_refresh(&transport, "access-2");
        transport.push(
            "https://animevui.com/api/anime/info/7667",
            401,
            r#"{"success":false,"message":"login","code":"PRIVATE_MODE"}"#,
        );
        transport.push(
            "https://animevui.com/api/anime/info/7667",
            200,
            fixture("info7667.json"),
        );
        let (provider, _env) = provider(transport, login_env());
        let detail = provider
            .get_update_detail(
                MediaRef {
                    id: "7667".into(),
                    url: String::new(),
                },
                true,
                false,
            )
            .expect("detail after refresh");
        assert_eq!(detail.card.id, "7667");
        assert!(detail.groups.is_empty());
    }

    #[test]
    fn settings_credentials_login_and_credential_changes_trigger_new_login() {
        let transport = Arc::new(MockTransport::new());
        let env = MemoryEnvironment::new();
        let (provider, env) = provider(transport.clone(), env);

        // Without credentials the plugin asks the user to fill the settings.
        let err = provider.get_user().unwrap_err();
        assert!(matches!(err, PluginError::AuthRequired(_)));
        assert!(transport.requests.lock().unwrap().is_empty());

        env.set_setting(KEY_LOGIN, "tester@example.test");
        env.set_setting(KEY_PASSWORD, "test-password");
        env.set_now_secs(1_700_000_000);
        seed_login(&transport, "access-1", "refresh-token-1", "Tester");
        let user = provider.get_user().expect("settings login");
        assert_eq!(user.name, "Tester");

        let requests = transport.requests.lock().unwrap();
        let login_request = requests.last().expect("login request");
        assert_eq!(login_request.url, LOGIN_URL);
        let body = login_request.body.as_deref().expect("json body");
        let value: serde_json::Value = serde_json::from_str(body).expect("valid json");
        assert_eq!(value["login"], "tester@example.test");
        assert_eq!(value["password"], "test-password");
        assert_eq!(value["remember"], true);
        drop(requests);

        // Changing credentials invalidates the cached session and logs in again.
        env.set_setting(KEY_LOGIN, "second@example.test");
        seed_login(&transport, "access-2", "refresh-token-2", "Tester 2");
        let user = provider.get_user().expect("new credentials");
        assert_eq!(user.name, "Tester 2");
    }

    #[test]
    fn invalid_credentials_require_auth() {
        let transport = Arc::new(MockTransport::new());
        transport.push(
            LOGIN_URL,
            401,
            r#"{"success":false,"message":"Sai tài khoản hoặc mật khẩu"}"#,
        );
        let (provider, env) = provider(transport, login_env());

        let err = provider.get_user().unwrap_err();
        assert!(matches!(err, PluginError::AuthRequired(_)));
        assert!(env.cached_session_json().is_none());
        assert!(env.default_value(KEY_REFRESH_TOKEN).is_none());
    }

    #[test]
    fn expired_access_token_refreshes_without_rotating_refresh_fingerprint() {
        let transport = Arc::new(MockTransport::new());
        seed_login(&transport, "access-1", "refresh-token-1", "Tester");
        seed_refresh(&transport, "access-2");
        transport.push(
            "https://animevui.com/api/anime/info/7667",
            200,
            fixture("info7667.json"),
        );
        transport.push(
            "https://animevui.com/api/anime/info/7667",
            200,
            fixture("info7667.json"),
        );
        let env = login_env();
        let expected_fp =
            Anime47Provider::credential_fingerprint("tester@example.test", "test-password");
        let (provider, env) = provider(transport.clone(), env);
        provider
            .get_update_detail(
                MediaRef {
                    id: "7667".into(),
                    url: String::new(),
                },
                true,
                false,
            )
            .expect("cached detail");
        assert_eq!(
            env.default_value(KEY_REFRESH_FP).as_deref(),
            Some(expected_fp.as_str())
        );

        // Expire the cached access token and force a refresh; the original
        // refresh token and credential fingerprint stay intact.
        env.set_now_secs(1_700_003_600);
        provider
            .get_update_detail(
                MediaRef {
                    id: "7667".into(),
                    url: String::new(),
                },
                true,
                false,
            )
            .expect("refreshed detail");
        assert_eq!(
            env.default_value(KEY_REFRESH_TOKEN).as_deref(),
            Some("refresh-token-1")
        );
        assert_eq!(
            env.default_value(KEY_REFRESH_FP).as_deref(),
            Some(expected_fp.as_str())
        );
    }
}
