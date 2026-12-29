//! `SourcePlugin` implementation for `asup.autos`.
//!
//! Module layout mirrors the boundary we want to keep: [`blob`] and [`html`] are
//! pure string parsing, while the transport is injected (native HTTP client or
//! the wasm plugin host imports).

pub mod blob;
pub mod html;

/// Native HTTP transport for tests and examples on non-wasm builds.
#[cfg(not(target_arch = "wasm32"))]
pub mod client;

/// Guest plugin glue: the wasm ABI exports and the host-import transport.
#[cfg(target_arch = "wasm32")]
mod plugin;

use std::sync::Mutex;

use api::{
    HomeFeed, HomeSection, Listing, ListingKind, MediaCard, MediaDetail, MediaRef, PagedRequest,
    PluginError, ResolvedStream, Result, SearchPage, SearchQuery, SourceMeta, SourcePlugin,
    StreamRequest, StreamSource,
};

pub const SOURCE_ID: &str = "asup";

/// Home rows are curated Blogger labels; each becomes one request.
const HOME_LABELS: &[(&str, &str)] = &[
    ("anime-moi", "Anime mới nhất"),
    ("anime-hot", "Đang hot"),
    ("anime-seri", "Anime bộ"),
    ("2026", "Phim 2026"),
];

pub struct AsupProvider {
    transport: Box<dyn api::HttpTransport>,
    /// Detail pages are needed twice by the UI (open series, then resolve a
    /// stream), and the site is rate limited, so keep the last few replies.
    #[cfg_attr(target_arch = "wasm32", allow(dead_code))]
    detail_cache: Mutex<Vec<(String, MediaDetail)>>,
    /// Related Blogger labels parsed from each post template, keyed by id.
    /// Kept beside the detail cache so `get_recommendations` can reuse the
    /// labels without re-fetching the post.
    #[cfg_attr(target_arch = "wasm32", allow(dead_code))]
    related_labels_cache: Mutex<Vec<(String, Vec<String>)>>,
}

/// Cache payloads persisted through the host cache: a wasm call gets a fresh
/// linear memory, so guest-local fields do not survive between operations.
#[cfg(target_arch = "wasm32")]
const DETAIL_CACHE_KEY: &str = "asup:detail:latest";
#[cfg(target_arch = "wasm32")]
const LABELS_CACHE_KEY: &str = "asup:labels:latest";

#[cfg(target_arch = "wasm32")]
#[derive(serde::Serialize, serde::Deserialize)]
struct CachedDetail {
    id: String,
    detail: MediaDetail,
}

#[cfg(target_arch = "wasm32")]
#[derive(serde::Serialize, serde::Deserialize)]
struct CachedLabels {
    id: String,
    labels: Vec<String>,
}

impl AsupProvider {
    pub fn new(transport: Box<dyn api::HttpTransport>) -> Self {
        Self {
            transport,
            detail_cache: Mutex::new(Vec::new()),
            related_labels_cache: Mutex::new(Vec::new()),
        }
    }

    /// Convenience constructor for native tests/examples.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn with_native_transport() -> Self {
        Self::new(Box::new(client::NativeTransport::new()))
    }

    fn get(&self, url: String) -> Result<String> {
        let response = self.transport.send(api::HttpRequest::get(url.clone()))?;
        if !response.is_success() {
            return Err(PluginError::HttpStatus {
                status: response.status,
                url,
            });
        }
        Ok(response.body)
    }

    /// `feeds/posts/default` with optional label / query / paging.
    fn feed_url(&self, options: FeedOptions) -> String {
        let mut url = format!("{}/feeds/posts/default", html::BASE_URL);
        if let Some(label) = options.label {
            url.push_str(&format!("/-/{label}"));
        }
        url.push_str(&format!(
            "?alt=json&max-results={}",
            options.request.per_page.clamp(1, 50)
        ));
        if options.request.page > 1 {
            let start = (options.request.page - 1) * options.request.per_page + 1;
            url.push_str(&format!("&start-index={start}"));
        }
        if let Some(query) = options.query {
            url.push_str(&format!("&q={}", urlencode(query)));
        }
        url
    }

    fn feed_entries(&self, options: FeedOptions) -> Result<Vec<FeedEntry>> {
        let body = self.get(self.feed_url(options))?;
        parse_feed(&body)
    }

    fn cached_detail(&self, id: &str) -> Option<MediaDetail> {
        #[cfg(target_arch = "wasm32")]
        {
            let encoded = sdk::host::cache_get(DETAIL_CACHE_KEY).ok()??;
            let cached: CachedDetail = serde_json::from_str(&encoded).ok()?;
            if cached.id == id {
                return Some(cached.detail);
            }
            return None;
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            let guard = self.detail_cache.lock().ok()?;
            guard
                .iter()
                .find(|(key, _)| key == id)
                .map(|(_, detail)| detail.clone())
        }
    }

    fn remember_detail(&self, detail: &MediaDetail) {
        #[cfg(target_arch = "wasm32")]
        {
            if let Ok(encoded) = serde_json::to_string(&CachedDetail {
                id: detail.card.id.clone(),
                detail: detail.clone(),
            }) {
                let _ = sdk::host::cache_set(DETAIL_CACHE_KEY, &encoded);
            }
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            if let Ok(mut guard) = self.detail_cache.lock() {
                guard.retain(|(key, _)| key != &detail.card.id);
                guard.insert(0, (detail.card.id.clone(), detail.clone()));
                guard.truncate(8);
            }
        }
    }

    fn cached_labels(&self, id: &str) -> Option<Vec<String>> {
        #[cfg(target_arch = "wasm32")]
        {
            let encoded = sdk::host::cache_get(LABELS_CACHE_KEY).ok()??;
            let cached: CachedLabels = serde_json::from_str(&encoded).ok()?;
            if cached.id == id {
                return Some(cached.labels);
            }
            return None;
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            let guard = self.related_labels_cache.lock().ok()?;
            guard
                .iter()
                .find(|(key, _)| key == id)
                .map(|(_, labels)| labels.clone())
        }
    }

    fn remember_labels(&self, id: &str, labels: &[String]) {
        if labels.is_empty() {
            return;
        }
        #[cfg(target_arch = "wasm32")]
        {
            if let Ok(encoded) = serde_json::to_string(&CachedLabels {
                id: id.to_string(),
                labels: labels.to_vec(),
            }) {
                let _ = sdk::host::cache_set(LABELS_CACHE_KEY, &encoded);
            }
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            if let Ok(mut guard) = self.related_labels_cache.lock() {
                guard.retain(|(key, _)| key != id);
                guard.insert(0, (id.to_string(), labels.to_vec()));
                guard.truncate(12);
            }
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct FeedOptions<'a> {
    request: PagedRequest,
    label: Option<&'a str>,
    query: Option<&'a str>,
}

#[derive(Debug, Clone)]
pub struct FeedEntry {
    pub title: String,
    pub url: String,
    pub content: String,
    pub published: Option<String>,
}

#[derive(serde::Deserialize)]
struct FeedRoot {
    feed: Option<FeedBody>,
}

#[derive(serde::Deserialize)]
struct FeedBody {
    #[serde(default)]
    entry: Vec<FeedEntryJson>,
}

#[derive(serde::Deserialize)]
struct FeedEntryJson {
    title: Option<TextValue>,
    #[serde(default)]
    link: Vec<FeedLinkJson>,
    content: Option<TextValue>,
    summary: Option<TextValue>,
    published: Option<TextValue>,
}

#[derive(serde::Deserialize)]
struct TextValue {
    #[serde(rename = "$t")]
    text: Option<String>,
}

#[derive(serde::Deserialize)]
struct FeedLinkJson {
    rel: Option<String>,
    href: Option<String>,
}

fn parse_feed(body: &str) -> Result<Vec<FeedEntry>> {
    let root: FeedRoot = serde_json::from_str(body)
        .map_err(|e| html::parse_error(format!("feed is not json: {e}")))?;
    let entries = root.feed.map(|feed| feed.entry).unwrap_or_default();

    Ok(entries
        .into_iter()
        .filter_map(|entry| {
            let title = entry.title?.text?;
            // The Blogger admin entry has an empty title and no media.
            if title.trim().is_empty() {
                return None;
            }
            let url = entry
                .link
                .iter()
                .find(|link| link.rel.as_deref() == Some("alternate"))
                .and_then(|link| link.href.as_deref())?
                .to_string();
            let content = entry
                .content
                .and_then(|value| value.text)
                .or_else(|| entry.summary.and_then(|value| value.text))
                .unwrap_or_default();
            let published = entry.published.and_then(|value| value.text);
            Some(FeedEntry {
                title,
                url,
                content,
                published,
            })
        })
        .collect())
}

impl SourcePlugin for AsupProvider {
    fn meta(&self) -> SourceMeta {
        SourceMeta {
            id: SOURCE_ID.to_string(),
            name: "Asupnimer".to_string(),
            version: env!("CARGO_PKG_VERSION").to_string(),
            homepage: html::BASE_URL.to_string(),
            description: Some("Nguồn anime vietsub/thuyết minh tổng hợp.".to_string()),
            languages: vec!["vi".to_string()],
            nsfw: Some(false),
        }
    }

    fn get_home(&self) -> Result<HomeFeed> {
        let mut sections = Vec::new();
        for (label, title) in HOME_LABELS {
            let result = self.feed_entries(FeedOptions {
                request: PagedRequest {
                    page: 1,
                    per_page: 12,
                },
                label: Some(label),
                query: None,
            });
            match result {
                Ok(entries) if !entries.is_empty() => {
                    let items = entries
                        .iter()
                        .map(|entry| {
                            html::card_from_feed_entry(
                                &entry.title,
                                &entry.url,
                                &entry.content,
                                entry.published.as_deref(),
                            )
                        })
                        .collect();
                    sections.push(HomeSection::scroller(*label, *title, items));
                }
                // A missing row must not hide the whole home page.
                Ok(_) => {}
                Err(_) => {}
            }
        }
        Ok(HomeFeed {
            title: Some("Asupnimer".to_string()),
            generated_at_ms: None,
            sections,
        })
    }

    fn get_listings(&self) -> Result<Vec<Listing>> {
        Ok(HOME_LABELS
            .iter()
            .map(|(label, title)| Listing {
                id: (*label).to_string(),
                name: (*title).to_string(),
                kind: ListingKind::Default,
            })
            .collect())
    }

    fn get_listing(&self, listing: Listing, page: PagedRequest) -> Result<SearchPage> {
        let per_page = page.per_page.clamp(1, 50);
        let entries = self.feed_entries(FeedOptions {
            request: PagedRequest {
                page: page.page.max(1),
                per_page,
            },
            label: Some(&listing.id),
            query: None,
        })?;
        let items: Vec<MediaCard> = entries
            .iter()
            .map(|entry| {
                html::card_from_feed_entry(
                    &entry.title,
                    &entry.url,
                    &entry.content,
                    entry.published.as_deref(),
                )
            })
            .collect();
        let has_more = items.len() as u32 >= per_page;
        Ok(SearchPage {
            query: listing.name,
            items,
            has_more,
        })
    }

    fn search(&self, query: SearchQuery) -> Result<SearchPage> {
        let text = query.text.trim().to_string();
        // Category links (genre, year, studio, ...) and filter chips arrive as
        // filter values; turn them into feed search terms so a filter-only
        // search still returns matching posts.
        let mut terms: Vec<String> = Vec::new();
        if !text.is_empty() {
            terms.push(text.clone());
        }
        for filter in &query.filters {
            match filter {
                api::FilterValue::Text { value, .. } | api::FilterValue::Select { value, .. } => {
                    if !value.trim().is_empty() {
                        terms.push(value.trim().to_string());
                    }
                }
                api::FilterValue::MultiSelect { included, .. } => {
                    terms.extend(included.iter().filter(|v| !v.trim().is_empty()).cloned());
                }
                _ => {}
            }
        }
        let search_text = terms.join(" ");
        if search_text.trim().is_empty() {
            return Ok(SearchPage {
                query: text,
                items: Vec::new(),
                has_more: false,
            });
        }

        // Feed search is structured and needs no HTML parsing, so try it first.
        let per_page = query.page.per_page.clamp(1, 50);
        let feed_entries = self
            .feed_entries(FeedOptions {
                request: PagedRequest {
                    page: query.page.page,
                    per_page,
                },
                label: None,
                query: Some(&search_text),
            })
            .unwrap_or_default();

        if !feed_entries.is_empty() {
            let items: Vec<MediaCard> = feed_entries
                .iter()
                .map(|entry| {
                    html::card_from_feed_entry(
                        &entry.title,
                        &entry.url,
                        &entry.content,
                        entry.published.as_deref(),
                    )
                })
                .collect();
            let has_more = items.len() as u32 >= per_page;
            return Ok(SearchPage {
                query: text,
                items,
                has_more,
            });
        }

        // Fall back to the HTML search page, which also matches labels.
        let url = format!(
            "{}/search?q={}&max-results={}",
            html::BASE_URL,
            urlencode(&search_text),
            per_page
        );
        let page_html = self.get(url)?;
        let links = html::post_links_from_search(&page_html);
        let mut items = Vec::new();
        for link in links.into_iter().take(per_page as usize) {
            match self.html_card(&link) {
                Ok(card) => items.push(card),
                Err(_) => continue,
            }
        }
        Ok(SearchPage {
            query: text,
            items,
            has_more: false,
        })
    }

    fn get_update_detail(
        &self,
        media: MediaRef,
        update_details: bool,
        update_episodes: bool,
    ) -> Result<MediaDetail> {
        let mut detail = self.fetch_detail(media)?;
        if !update_details {
            return Ok(MediaDetail {
                card: MediaCard {
                    id: detail.card.id,
                    url: detail.card.url,
                    ..Default::default()
                },
                groups: if update_episodes {
                    detail.groups
                } else {
                    Vec::new()
                },
                playable_episode_count: if update_episodes {
                    detail.playable_episode_count
                } else {
                    0
                },
                ..Default::default()
            });
        }
        if !update_episodes {
            detail.groups.clear();
            detail.playable_episode_count = 0;
        }
        Ok(detail)
    }

    fn get_recommendations(&self, media: MediaRef, limit: u32) -> Result<Vec<MediaCard>> {
        let limit = limit.clamp(1, 30) as usize;
        let detail = self.fetch_detail(media)?;
        let id = detail.card.id.clone();
        let current_url = detail.card.url.clone();

        let mut labels = self
            .cached_labels(&id)
            .filter(|labels| !labels.is_empty())
            .unwrap_or_default();
        if labels.is_empty() && !current_url.is_empty() {
            if let Ok(page) = self.get(current_url.clone()) {
                labels = html::related_labels_from_post(&page);
                self.remember_labels(&id, &labels);
            }
        }

        let selected = html::prioritized_recommendation_labels(&labels, 4);
        let per_page = (limit * 2).clamp(8, 16) as u32;
        let mut batches: Vec<Vec<MediaCard>> = Vec::new();
        for label in selected {
            let entries = self
                .feed_entries(FeedOptions {
                    request: PagedRequest { page: 1, per_page },
                    label: Some(&label),
                    query: None,
                })
                .unwrap_or_default();
            if entries.is_empty() {
                continue;
            }
            batches.push(
                entries
                    .iter()
                    .map(|entry| {
                        html::card_from_feed_entry(
                            &entry.title,
                            &entry.url,
                            &entry.content,
                            entry.published.as_deref(),
                        )
                    })
                    .collect(),
            );
        }

        Ok(html::merge_recommendation_cards(
            &batches,
            &id,
            &current_url,
            limit,
        ))
    }

    fn resolve_stream(&self, request: StreamRequest) -> Result<ResolvedStream> {
        let detail = self.fetch_detail(request.media)?;
        let group = detail
            .groups
            .get(request.group_index as usize)
            .ok_or_else(|| PluginError::NoStream("server group not found".into()))?;
        let episode = group
            .episodes
            .get(request.episode_index as usize)
            .ok_or_else(|| PluginError::NoStream("episode not found".into()))?;

        let mut sources: Vec<StreamSource> = episode
            .sources
            .iter()
            .filter(|source| !source.url.is_empty())
            .cloned()
            .collect();
        sources.sort_by_key(|source| preference(&source.kind));

        let mut iter = sources.into_iter();
        let first = iter
            .next()
            .ok_or_else(|| PluginError::NoStream(format!("episode {}", episode.label)))?;

        Ok(ResolvedStream {
            episode_label: episode.label.clone(),
            group_label: group.display_name(),
            source: first,
            alternatives: iter.collect(),
        })
    }
}

impl AsupProvider {
    fn fetch_detail(&self, media: MediaRef) -> Result<MediaDetail> {
        let id = if media.id.is_empty() {
            html::path_id(&media.url)
        } else {
            media.id.clone()
        };
        if let Some(detail) = self.cached_detail(&id) {
            return Ok(detail);
        }

        let url = if media.url.is_empty() {
            format!("{}/{id}.html", html::BASE_URL)
        } else {
            media.url.clone()
        };
        let page = self.get(url.clone())?;
        let detail = self.detail_from_html(&page, &url, &id)?;
        let labels = html::related_labels_from_post(&page);
        self.remember_labels(&id, &labels);
        self.remember_detail(&detail);
        Ok(detail)
    }

    fn html_card(&self, url: &str) -> Result<MediaCard> {
        let page = self.get(url.to_string())?;
        let parsed = html::ParsedHtml::parse(&page);
        let title = parsed
            .meta_block("tenviet")
            .or_else(|| parsed.meta_block("tenanh"))
            .unwrap_or_else(|| html::path_id(url));
        let (vn, en, year, episode) = html::split_title(&title);
        let display = vn
            .clone()
            .or_else(|| en.clone())
            .unwrap_or_else(|| title.clone());
        let poster = parsed.poster();
        let synopsis = parsed
            .meta_block("noidung")
            .map(|text| html::synopsis_from_block(&text))
            .filter(|text| !text.is_empty());
        let genres = parsed
            .meta_block("theloai")
            .map(|text| html::genres_from_block(&text))
            .filter(|items| !items.is_empty());
        let status = parsed.meta_block("stt");
        let quality_source = format!(
            "{} {}",
            title,
            html::badges_from(&title, episode.as_deref()).join(" ")
        );
        let authors = parsed
            .meta_block("tacgia")
            .map(|text| html::people_from_block(&text));
        let studio = parsed.meta_block("studio");
        let country = parsed.meta_block("quocgia");
        let release_year = year.or_else(|| html::year_from_url(url));
        let genre_links = genres
            .as_ref()
            .map(|items| html::genre_links(items.iter().cloned()))
            .filter(|links| !links.is_empty());
        Ok(MediaCard {
            id: html::path_id(url),
            url: url.to_string(),
            title: display,
            original_title: Some(title.clone()),
            titles: html::titles_from_split(vn, en),
            poster: poster.clone(),
            backdrop: poster,
            synopsis,
            latest_episode: episode.clone(),
            badges: html::badges_from(&title, episode.as_deref()),
            year: release_year,
            episode_count: episode.as_deref().and_then(html::episode_number),
            rating: None,
            rating_count: None,
            status: status.clone(),
            status_kind: status.as_deref().and_then(html::status_kind_from_label),
            content_rating: html::content_rating_from_text(&title),
            genres,
            authors: authors.clone(),
            studio: studio.clone(),
            country: country.clone(),
            is_featured: None,
            views: None,
            next_episode_air_info: None,
            quality_tag: html::quality_tag_from_text(&quality_source),
            seasons: None,
            extra: Some(vec![api::KeyValue {
                key: "source_url".to_string(),
                value: url.to_string(),
            }]),
            source_id: Some(SOURCE_ID.to_string()),
            release_year: html::select_link("year", release_year.map(|y| y.to_string())),
            genre_links,
            author_links: authors
                .as_ref()
                .map(|items| html::select_links("author", items.iter().cloned()))
                .filter(|links| !links.is_empty()),
            studio_link: html::select_link("studio", studio),
            season_of: None,
            country_links: country
                .as_ref()
                .map(|value| html::select_links("country", std::iter::once(value.clone())))
                .filter(|links| !links.is_empty()),
            episodes: None,
        })
    }

    fn detail_from_html(&self, page: &str, url: &str, id: &str) -> Result<MediaDetail> {
        let blob_text = html::require_blob(page)?;
        let mut payload = blob::parse_payload(blob_text);
        let parsed = html::ParsedHtml::parse(page);

        // The visible title is rendered by inline JS; the `[Tập 06 …]` bracket and
        // the VN/EN split come from the raw `var a = "…"` literal next to it.
        let raw_title = parsed
            .meta_block("tenviet")
            .or_else(|| parsed.meta_block("tenanh"))
            .or_else(|| extract_js_title(page))
            .unwrap_or_default();
        let (vn, en, year, episode) = html::split_title(&raw_title);
        let display = vn
            .clone()
            .or_else(|| en.clone())
            .unwrap_or_else(|| raw_title.clone());

        let synopsis = parsed
            .meta_block("noidung")
            .map(|text| html::synopsis_from_block(&text))
            .filter(|text| !text.is_empty());
        let genres = parsed
            .meta_block("theloai")
            .map(|text| html::genres_from_block(&text))
            .unwrap_or_default();

        let poster = parsed.poster();

        let country = parsed.meta_block("quocgia");
        let status = parsed.meta_block("stt");
        let authors = parsed
            .meta_block("tacgia")
            .map(|text| html::people_from_block(&text));
        let studio = parsed.meta_block("studio");
        let release_date = parsed.meta_block("lichchieu");
        let duration_seconds = parsed
            .meta_block("time")
            .and_then(|text| html::duration_seconds_from_text(&text));
        let quality_source = format!(
            "{} {} {}",
            raw_title,
            html::badges_from(&raw_title, episode.as_deref()).join(" "),
            payload
                .groups
                .iter()
                .flat_map(|group| group.episodes.iter())
                .flat_map(|episode| episode.sources.iter())
                .filter_map(|source| source.quality.as_deref())
                .collect::<Vec<_>>()
                .join(" ")
        );
        let quality_tag = html::quality_tag_from_text(&quality_source);
        let content_rating =
            html::content_rating_from_text(&format!("{} {}", raw_title, genres.join(" ")));
        let status_kind = status.as_deref().and_then(html::status_kind_from_label);
        for group in &mut payload.groups {
            if group.language.is_none() {
                group.language = Some("vi".to_string());
            }
            for episode in &mut group.episodes {
                if episode.language.is_none() {
                    episode.language = Some("vi".to_string());
                }
                if episode.url.is_none() {
                    episode.url = Some(url.to_string());
                }
            }
        }
        let release_year = year.or_else(|| html::year_from_url(url));
        let card = MediaCard {
            id: id.to_string(),
            url: url.to_string(),
            title: display,
            original_title: Some(raw_title.clone()),
            titles: html::titles_from_split(vn, en),
            poster: poster.clone(),
            backdrop: poster.clone(),
            synopsis: synopsis.clone(),
            latest_episode: episode.clone(),
            badges: html::badges_from(&raw_title, episode.as_deref()),
            year: release_year,
            episode_count: episode.as_deref().and_then(html::episode_number),
            rating: None,
            rating_count: None,
            status: status.clone(),
            status_kind,
            content_rating,
            genres: if genres.is_empty() {
                None
            } else {
                Some(genres.clone())
            },
            authors: authors.clone(),
            studio: studio.clone(),
            country: country.clone(),
            is_featured: None,
            views: None,
            next_episode_air_info: None,
            quality_tag: quality_tag.clone(),
            seasons: None,
            extra: None,
            source_id: Some(SOURCE_ID.to_string()),
            release_year: html::select_link("year", release_year.map(|y| y.to_string())),
            genre_links: (!genres.is_empty()).then(|| html::genre_links(genres.iter().cloned())),
            author_links: authors
                .as_ref()
                .map(|items| html::select_links("author", items.iter().cloned()))
                .filter(|links| !links.is_empty()),
            studio_link: html::select_link("studio", studio.clone()),
            season_of: None,
            country_links: country
                .as_ref()
                .map(|value| html::select_links("country", std::iter::once(value.clone())))
                .filter(|links| !links.is_empty()),
            episodes: None,
        };

        Ok(MediaDetail {
            card,
            synopsis,
            genres,
            country,
            year: year.or_else(|| html::year_from_url(url)),
            status,
            status_kind,
            director: parsed.meta_block("daodien"),
            cast: parsed
                .meta_block("dienvien")
                .map(|text| html::people_from_block(&text))
                .unwrap_or_default(),
            authors,
            studio,
            rating: None,
            rating_count: None,
            content_rating,
            is_featured: None,
            views: None,
            next_episode_air_info: None,
            quality_tag,
            release_date,
            duration_seconds,
            trailer_url: None,
            original_title: Some(raw_title),
            episode_count: Some(payload.total_count()),
            backdrop: poster,
            seasons: Vec::new(),
            playable_episode_count: payload.playable_count(),
            groups: payload.groups,
            extra: None,
        })
    }
}

/// Lower rank = preferred. A direct/HLS file plays natively, YouTube needs an
/// embedded player, anything else has to leave the app.
fn preference(kind: &api::StreamKind) -> u8 {
    match kind {
        api::StreamKind::Direct => 0,
        api::StreamKind::Hls => 1,
        api::StreamKind::Youtube => 2,
        api::StreamKind::Embed => 3,
    }
}

fn extract_js_title(page: &str) -> Option<String> {
    // `var a = "Chuyển sinh … [Tập 06 Thuyết Minh]"`
    let marker = "var a = \"";
    let start = page.find(marker)? + marker.len();
    let rest = &page[start..];
    let end = rest.find('\"')?;
    Some(rest[..end].trim().to_string())
}

fn urlencode(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for byte in text.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(byte as char)
            }
            b' ' => out.push_str("%20"),
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}
