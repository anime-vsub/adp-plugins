//! JSON response shapes and DTO mapping for the Anime47 API.

use std::collections::{HashMap, HashSet};

use api::{
    AnimeStatus, AnimeWithEpisode, CategoryLink, ContentRating, Episode, FilterValue, KeyValue,
    LocalizedTitle, MediaCard, MediaDetail, MediaRef, PlaybackHint, ResolvedStream, SearchPage,
    ServerGroup, StreamKind, StreamSource, SubtitleInfo, TimeRange,
};
use serde::{Deserialize, Deserializer};
use serde_json::Value;

use crate::{SITE_BASE, SOURCE_ID};

// ---------------------------------------------------------------------------
// Small serde helpers
// ---------------------------------------------------------------------------

fn de_opt_string<'de, D>(deserializer: D) -> Result<Option<String>, D::Error>
where
    D: Deserializer<'de>,
{
    let value = Option::<Value>::deserialize(deserializer)?;
    Ok(value.and_then(|value| match value {
        Value::String(text) => Some(text),
        Value::Number(number) => Some(number.to_string()),
        Value::Bool(flag) => Some(flag.to_string()),
        _ => None,
    }))
}

fn de_opt_bool<'de, D>(deserializer: D) -> Result<Option<bool>, D::Error>
where
    D: Deserializer<'de>,
{
    let value = Option::<Value>::deserialize(deserializer)?;
    Ok(value.and_then(|value| match value {
        Value::Bool(flag) => Some(flag),
        Value::Number(number) => Some(number.as_i64().unwrap_or(0) != 0),
        Value::String(text) => match text.trim().to_ascii_lowercase().as_str() {
            "1" | "true" | "yes" | "on" => Some(true),
            "0" | "false" | "no" | "off" | "" => Some(false),
            _ => None,
        },
        _ => None,
    }))
}

fn de_opt_f64<'de, D>(deserializer: D) -> Result<Option<f64>, D::Error>
where
    D: Deserializer<'de>,
{
    let value = Option::<Value>::deserialize(deserializer)?;
    Ok(value.and_then(|value| match value {
        Value::Number(number) => number.as_f64(),
        Value::String(text) => text.trim().parse::<f64>().ok(),
        _ => None,
    }))
}

fn parse_u32(value: Option<&str>) -> Option<u32> {
    let value = value?.trim();
    if value.is_empty() {
        return None;
    }
    value
        .parse::<u64>()
        .ok()
        .and_then(|number| u32::try_from(number).ok())
        .or_else(|| {
            value
                .parse::<f64>()
                .ok()
                .filter(|n| *n >= 0.0)
                .map(|n| n as u32)
        })
}

fn parse_u64(value: Option<&str>) -> Option<u64> {
    let value = value?.trim();
    if value.is_empty() {
        return None;
    }
    value.parse::<u64>().ok().or_else(|| {
        value
            .parse::<f64>()
            .ok()
            .filter(|n| *n >= 0.0)
            .map(|n| n as u64)
    })
}

fn parse_f64(value: Option<&str>) -> Option<f64> {
    let value = value?.trim();
    if value.is_empty() {
        return None;
    }
    value
        .parse::<f64>()
        .ok()
        .filter(|number| number.is_finite())
}

fn parse_year(value: Option<&str>) -> Option<u32> {
    let value = value?.trim();
    if value.is_empty() || value.eq_ignore_ascii_case("unknown") {
        return None;
    }
    let bytes = value.as_bytes();
    for index in 0..bytes.len() {
        if index + 4 > bytes.len() {
            break;
        }
        let chunk = &bytes[index..index + 4];
        if chunk.iter().all(u8::is_ascii_digit) {
            if let Ok(year) = value[index..index + 4].parse::<u32>() {
                if (1900..=2100).contains(&year) {
                    return Some(year);
                }
            }
        }
    }
    None
}

pub fn absolute_url(link: &str) -> String {
    let link = link.trim();
    if link.is_empty() {
        return String::new();
    }
    if link.starts_with("http://") || link.starts_with("https://") {
        return link.to_string();
    }
    if link.starts_with("//") {
        return format!("https:{link}");
    }
    if link.starts_with('/') {
        return format!("{SITE_BASE}{link}");
    }
    format!("{SITE_BASE}/{link}")
}

fn normalize_image(image: Option<String>) -> Option<String> {
    let image = image?;
    let trimmed = image.trim();
    if trimmed.is_empty() || trimmed.contains("placeholder.com") {
        return None;
    }
    Some(absolute_url(trimmed))
}

fn id_from_link(link: &str) -> Option<String> {
    let path = link
        .split(['?', '#'])
        .next()
        .unwrap_or(link)
        .trim_end_matches('/');
    // Prefer the canonical `/m123.html` suffix.
    if let Some(rest) = path.rsplit_once("/m") {
        let tail = rest.1.trim_end_matches(".html");
        if !tail.is_empty() && tail.chars().all(|c| c.is_ascii_digit()) {
            return Some(tail.to_string());
        }
    }
    // Then the last all-digit path segment (`/phim/.../11696`).
    let last_segment = path.rsplit('/').next().unwrap_or(path);
    if !last_segment.is_empty() && last_segment.chars().all(|c| c.is_ascii_digit()) {
        return Some(last_segment.to_string());
    }
    // Finally a trailing `-123` (filter links and episode watch links).
    let tail = last_segment.trim_end_matches(".html");
    if let Some((_, digits)) = tail.rsplit_once('-') {
        if !digits.is_empty() && digits.chars().all(|c| c.is_ascii_digit()) {
            return Some(digits.to_string());
        }
    }
    None
}

pub fn resolve_media_id(media: &MediaRef) -> Option<String> {
    let id = media.id.trim();
    if !id.is_empty() {
        if id.chars().all(|c| c.is_ascii_digit()) {
            return Some(id.to_string());
        }
        if let Some(parsed) = id_from_link(id) {
            return Some(parsed);
        }
        if let Some(parsed) = id_from_link(&media.url) {
            return Some(parsed);
        }
        return Some(id.to_string());
    }
    id_from_link(&media.url)
}

fn resolve_id(id: Option<String>, link: Option<&str>) -> String {
    if let Some(id) = id.filter(|value| !value.trim().is_empty()) {
        return id.trim().to_string();
    }
    link.and_then(id_from_link).unwrap_or_default()
}

fn extra(url: &str, pairs: &[(&str, String)]) -> Option<Vec<KeyValue>> {
    let mut items = Vec::new();
    if !url.is_empty() {
        items.push(KeyValue {
            key: "source_url".into(),
            value: url.to_string(),
        });
    }
    for (key, value) in pairs {
        if !value.trim().is_empty() {
            items.push(KeyValue {
                key: (*key).to_string(),
                value: value.clone(),
            });
        }
    }
    if items.is_empty() {
        None
    } else {
        Some(items)
    }
}

// ---------------------------------------------------------------------------
// Shared metadata mapping
// ---------------------------------------------------------------------------

fn map_language(raw: Option<&str>) -> Option<String> {
    let raw = raw?.trim();
    if raw.is_empty() {
        return None;
    }
    let lower = raw.to_ascii_lowercase();
    let mapped = match lower.as_str() {
        "en" | "english" => Some("en"),
        "ja" | "jp" | "japanese" => Some("ja"),
        "vi" | "vietnamese" | "tiếng việt" | "tieng viet" => Some("vi"),
        "ko" | "korean" => Some("ko"),
        "zh" | "zh-cn" | "zh-hans" | "chinese" => Some("zh"),
        "fr" | "french" => Some("fr"),
        "es" | "spanish" | "spanish, castilian" => Some("es"),
        "de" | "german" => Some("de"),
        "it" | "italian" => Some("it"),
        "pt" | "portuguese" => Some("pt"),
        "ru" | "russian" => Some("ru"),
        "id" | "indonesian" => Some("id"),
        "th" | "thai" => Some("th"),
        "ms" | "malay" => Some("ms"),
        "synonyms" | "synonym" => None,
        _ if raw.len() <= 12
            && raw
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') =>
        {
            Some(lower.as_str())
        }
        _ => None,
    };
    mapped.map(|code| match code {
        "en" => "en".to_string(),
        "ja" => "ja".to_string(),
        "vi" => "vi".to_string(),
        other => other.to_string(),
    })
}

fn map_titles(titles: Option<Vec<TitleJson>>) -> Vec<LocalizedTitle> {
    let mut seen = HashSet::new();
    let mut result = Vec::new();
    for title in titles.unwrap_or_default() {
        let Some(text) = title
            .title
            .map(|text| text.trim().to_string())
            .filter(|text| !text.is_empty())
        else {
            continue;
        };
        let language = map_language(title.language.as_deref());
        if seen.insert((language.clone(), text.clone())) {
            result.push(LocalizedTitle {
                language,
                title: text,
            });
        }
    }
    result
}

fn original_title_from(main_title: &str, titles: &[LocalizedTitle]) -> Option<String> {
    titles
        .iter()
        .find(|title| title.language.as_deref() == Some("ja") && title.title != main_title)
        .or_else(|| {
            titles
                .iter()
                .find(|title| title.language.as_deref() == Some("en") && title.title != main_title)
        })
        .or_else(|| titles.iter().find(|title| title.title != main_title))
        .map(|title| title.title.clone())
}

fn status_kind(status: Option<&str>) -> Option<AnimeStatus> {
    let status = status?.trim().to_ascii_lowercase();
    match status.as_str() {
        "ongoing" | "airing" | "currently airing" | "publishing" => Some(AnimeStatus::Ongoing),
        "completed" | "complete" | "finished" | "finished airing" => Some(AnimeStatus::Completed),
        "hiatus" | "paused" => Some(AnimeStatus::Hiatus),
        "cancelled" | "canceled" => Some(AnimeStatus::Cancelled),
        "upcoming" | "not yet aired" | "unknown" => Some(AnimeStatus::Unknown),
        _ => None,
    }
}

fn content_rating_from_label(label: Option<&str>) -> Option<ContentRating> {
    let label = label?.trim().to_ascii_uppercase();
    if label.is_empty() {
        return None;
    }
    if label.contains("18+") || label == "R" || label == "NC-17" || label == "R18" {
        Some(ContentRating::Nsfw)
    } else if label.contains("PG-13") || label.contains("13") || label.contains("16") {
        Some(ContentRating::Suggestive)
    } else if label == "G" || label == "PG" || label.contains("ALL") {
        Some(ContentRating::Safe)
    } else {
        None
    }
}

fn genre_name_list(genres: Option<Vec<String>>) -> Option<Vec<String>> {
    let list: Vec<String> = genres
        .unwrap_or_default()
        .into_iter()
        .map(|genre| genre.trim().to_string())
        .filter(|genre| !genre.is_empty())
        .collect();
    if list.is_empty() {
        None
    } else {
        Some(list)
    }
}

fn genre_names_and_links(
    genres: Option<&Vec<GenreObj>>,
) -> (Option<Vec<String>>, Option<Vec<CategoryLink>>) {
    let mut names = Vec::new();
    let mut links = Vec::new();
    let mut seen = HashSet::new();
    for genre in genres.into_iter().flatten() {
        let Some(name) = genre
            .name
            .as_deref()
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .map(str::to_string)
        else {
            continue;
        };
        if seen.insert(name.clone()) {
            names.push(name.clone());
        }
        let id = genre
            .id
            .as_deref()
            .map(str::trim)
            .filter(|id| !id.is_empty())
            .map(str::to_string);
        let mut filters = Vec::new();
        if let Some(id) = id {
            filters.push(FilterValue::MultiSelect {
                id: "genres".into(),
                included: vec![id],
                excluded: Vec::new(),
            });
        }
        links.push(CategoryLink { name, filters });
    }
    let names = if names.is_empty() { None } else { Some(names) };
    let links = if links.is_empty() { None } else { Some(links) };
    (names, links)
}

fn release_year_link(year: Option<u32>) -> Option<CategoryLink> {
    let year = year?;
    Some(CategoryLink {
        name: year.to_string(),
        filters: vec![FilterValue::Select {
            id: "year".into(),
            value: year.to_string(),
        }],
    })
}

fn badges_from(
    sub: Option<bool>,
    dub: Option<bool>,
    lang_subs: Option<&str>,
    extra_badges: &[Option<String>],
) -> Vec<String> {
    let mut badges = Vec::new();
    let mut push = |badge: String| {
        if !badge.is_empty() && !badges.contains(&badge) {
            badges.push(badge);
        }
    };
    let langs = lang_subs.unwrap_or("").to_ascii_lowercase();
    if langs
        .split([',', ';', '|'])
        .any(|part| part.trim() == "vi" || part.trim() == "vietsub")
        || sub == Some(true)
    {
        push("Vietsub".into());
    }
    if langs
        .split([',', ';', '|'])
        .any(|part| part.trim() == "en" || part.trim() == "english")
    {
        push("English".into());
    }
    if dub == Some(true) {
        push("Thuyết Minh".into());
    }
    for badge in extra_badges.iter().flatten() {
        push(badge.clone());
    }
    badges
}

fn latest_label(current_episode: Option<&str>) -> Option<String> {
    let number = current_episode?.trim();
    if number.is_empty() || number == "0" || number == "00" {
        return None;
    }
    Some(format!("Tập {number}"))
}

fn episode_number_value(current_episode: Option<&str>) -> Option<u32> {
    let number = parse_u32(current_episode)?;
    if number == 0 {
        None
    } else {
        Some(number)
    }
}

// ---------------------------------------------------------------------------
// Home
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Default, Deserialize)]
struct TitleJson {
    #[serde(default, deserialize_with = "de_opt_string")]
    language: Option<String>,
    #[serde(default, deserialize_with = "de_opt_string")]
    title: Option<String>,
}

#[derive(Debug, Deserialize)]
struct HeroJson {
    #[serde(default, deserialize_with = "de_opt_string")]
    id: Option<String>,
    #[serde(default, deserialize_with = "de_opt_string")]
    title: Option<String>,
    #[serde(default, deserialize_with = "de_opt_string")]
    link: Option<String>,
    #[serde(default, deserialize_with = "de_opt_string")]
    poster: Option<String>,
    #[serde(default, deserialize_with = "de_opt_string")]
    backdrop_image: Option<String>,
    #[serde(rename = "backdropImage", default, deserialize_with = "de_opt_string")]
    backdrop_image_camel: Option<String>,
    #[serde(default, deserialize_with = "de_opt_string")]
    description: Option<String>,
    #[serde(rename = "releaseDate", default, deserialize_with = "de_opt_string")]
    release_date: Option<String>,
    #[serde(default, deserialize_with = "de_opt_string")]
    rating: Option<String>,
    #[serde(default, deserialize_with = "de_opt_string")]
    quality: Option<String>,
    #[serde(default)]
    genres: Option<Vec<String>>,
    #[serde(rename = "mediaType", default, deserialize_with = "de_opt_string")]
    media_type: Option<String>,
    #[serde(rename = "ageRating", default, deserialize_with = "de_opt_string")]
    age_rating: Option<String>,
    #[serde(rename = "maturityLevel", default, deserialize_with = "de_opt_string")]
    maturity_level: Option<String>,
}

pub fn map_hero_cards(body: &str) -> api::Result<Vec<MediaCard>> {
    let items: Vec<HeroJson> = parse_items(body, "hero section")?;
    Ok(items.into_iter().filter_map(hero_card).collect())
}

fn hero_card(item: HeroJson) -> Option<MediaCard> {
    let link = item.link.unwrap_or_default();
    let id = resolve_id(item.id, Some(&link));
    let title = item.title.unwrap_or_default().trim().to_string();
    if id.is_empty() && title.is_empty() {
        return None;
    }
    let url = absolute_url(&link);
    let poster = normalize_image(item.poster);
    let backdrop = normalize_image(item.backdrop_image)
        .or_else(|| normalize_image(item.backdrop_image_camel))
        .or_else(|| poster.clone());
    let year = parse_year(item.release_date.as_deref());
    let rating = parse_f64(item.rating.as_deref()).filter(|value| *value > 0.0);
    let genres = genre_name_list(item.genres);
    let mut badges = Vec::new();
    if let Some(media_type) = item.media_type.filter(|value| !value.trim().is_empty()) {
        badges.push(media_type);
    }
    let extra = extra(&url, &[]);
    Some(MediaCard {
        id,
        url,
        title,
        original_title: None,
        titles: Vec::new(),
        poster,
        backdrop,
        synopsis: item
            .description
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty()),
        latest_episode: None,
        badges,
        year,
        episode_count: None,
        rating,
        rating_count: None,
        status: None,
        status_kind: None,
        content_rating: content_rating_from_label(
            item.age_rating
                .as_deref()
                .or(item.maturity_level.as_deref()),
        ),
        genres,
        authors: None,
        studio: None,
        country: None,
        is_featured: Some(true),
        views: None,
        next_episode_air_info: None,
        quality_tag: item.quality.filter(|value| !value.trim().is_empty()),
        seasons: None,
        extra,
        source_id: Some(SOURCE_ID.to_string()),
        release_year: release_year_link(year),
        genre_links: None,
        author_links: None,
        studio_link: None,
        season_of: None,
        country_links: None,
        episodes: None,
    })
}

#[derive(Debug, Deserialize)]
struct TrendingJson {
    #[serde(default, deserialize_with = "de_opt_string")]
    id: Option<String>,
    #[serde(default, deserialize_with = "de_opt_string")]
    link: Option<String>,
    #[serde(default, deserialize_with = "de_opt_string")]
    title: Option<String>,
    #[serde(default)]
    titles: Option<Vec<TitleJson>>,
    #[serde(rename = "posterUrl", default, deserialize_with = "de_opt_string")]
    poster_url: Option<String>,
    #[serde(default, deserialize_with = "de_opt_string")]
    rank: Option<String>,
    #[serde(default, deserialize_with = "de_opt_string")]
    description: Option<String>,
    #[serde(default, deserialize_with = "de_opt_string")]
    year: Option<String>,
    #[serde(default, deserialize_with = "de_opt_string")]
    status: Option<String>,
    #[serde(default)]
    genres: Option<Vec<String>>,
}

pub fn map_trending_cards(body: &str) -> api::Result<Vec<MediaCard>> {
    let items: Vec<TrendingJson> = parse_items(body, "trending section")?;
    Ok(items.into_iter().filter_map(trending_card).collect())
}

fn trending_card(item: TrendingJson) -> Option<MediaCard> {
    let link = item.link.unwrap_or_default();
    let id = resolve_id(item.id, Some(&link));
    let title = item.title.unwrap_or_default().trim().to_string();
    if id.is_empty() && title.is_empty() {
        return None;
    }
    let url = absolute_url(&link);
    let poster = normalize_image(item.poster_url);
    let titles = map_titles(item.titles);
    let year = parse_year(item.year.as_deref());
    let genres = genre_name_list(item.genres);
    let rank = item
        .rank
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty());
    let extra_pairs: Vec<(&str, String)> = rank
        .as_ref()
        .map(|rank| vec![("rank", rank.clone())])
        .unwrap_or_default();
    Some(MediaCard {
        id,
        url: url.clone(),
        title: title.clone(),
        original_title: original_title_from(&title, &titles),
        titles,
        poster: poster.clone(),
        backdrop: poster,
        synopsis: item
            .description
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty()),
        latest_episode: None,
        badges: Vec::new(),
        year,
        episode_count: None,
        rating: None,
        rating_count: None,
        status: item.status.clone().filter(|value| !value.trim().is_empty()),
        status_kind: status_kind(item.status.as_deref()),
        content_rating: None,
        genres,
        authors: None,
        studio: None,
        country: None,
        is_featured: None,
        views: None,
        next_episode_air_info: None,
        quality_tag: None,
        seasons: None,
        extra: extra(&url, &extra_pairs),
        source_id: Some(SOURCE_ID.to_string()),
        release_year: release_year_link(year),
        genre_links: None,
        author_links: None,
        studio_link: None,
        season_of: None,
        country_links: None,
        episodes: None,
    })
}

#[derive(Debug, Default, Deserialize)]
struct DataList<T> {
    #[serde(default)]
    data: Vec<T>,
}

#[derive(Debug, Default, Deserialize)]
struct LatestPostJson {
    #[serde(default, deserialize_with = "de_opt_string")]
    id: Option<String>,
    #[serde(default, deserialize_with = "de_opt_string")]
    link: Option<String>,
    #[serde(default, deserialize_with = "de_opt_string")]
    title: Option<String>,
    #[serde(default)]
    titles: Option<Vec<TitleJson>>,
    #[serde(default, deserialize_with = "de_opt_string")]
    description: Option<String>,
    #[serde(default, deserialize_with = "de_opt_string")]
    episodes: Option<String>,
    #[serde(default, deserialize_with = "de_opt_string")]
    status: Option<String>,
    #[serde(rename = "badgeRating", default, deserialize_with = "de_opt_string")]
    badge_rating: Option<String>,
    #[serde(
        rename = "current_episode",
        default,
        deserialize_with = "de_opt_string"
    )]
    current_episode: Option<String>,
    #[serde(rename = "post_view", default, deserialize_with = "de_opt_string")]
    post_view: Option<String>,
    #[serde(default)]
    genres: Option<Vec<String>>,
    #[serde(default, deserialize_with = "de_opt_string")]
    image: Option<String>,
    #[serde(default, deserialize_with = "de_opt_bool")]
    sub: Option<bool>,
    #[serde(default, deserialize_with = "de_opt_bool")]
    dub: Option<bool>,
    #[serde(rename = "type", default, deserialize_with = "de_opt_string")]
    media_type: Option<String>,
    #[serde(rename = "lang_subs", default, deserialize_with = "de_opt_string")]
    lang_subs: Option<String>,
}

fn parse_items<T: serde::de::DeserializeOwned>(body: &str, what: &str) -> api::Result<Vec<T>> {
    let value: Value = serde_json::from_str(body)
        .map_err(|error| api::PluginError::Parse(format!("{what} is not JSON: {error}")))?;
    let root = match value {
        Value::Object(mut map) if map.contains_key("data") => {
            map.remove("data").unwrap_or(Value::Null)
        }
        other => other,
    };
    match root {
        Value::Array(items) => items
            .into_iter()
            .map(|item| {
                serde_json::from_value::<T>(item).map_err(|error| {
                    api::PluginError::Parse(format!("{what} item is invalid: {error}"))
                })
            })
            .collect(),
        Value::Object(_) => {
            let item: T = serde_json::from_value(root)
                .map_err(|error| api::PluginError::Parse(format!("{what} is invalid: {error}")))?;
            Ok(vec![item])
        }
        Value::Null => Ok(Vec::new()),
        _ => Err(api::PluginError::Parse(format!(
            "{what} has an unexpected shape"
        ))),
    }
}

pub fn map_latest_cards(body: &str) -> api::Result<Vec<MediaCard>> {
    let items: Vec<LatestPostJson> = parse_items(body, "latest post list")?;
    Ok(items
        .into_iter()
        .filter_map(|item| latest_post_card(&item))
        .collect())
}

pub fn map_latest_episodes(body: &str) -> api::Result<Vec<AnimeWithEpisode>> {
    let items: Vec<LatestPostJson> = parse_items(body, "latest episode list")?;
    Ok(items
        .into_iter()
        .filter_map(|item| {
            let card = latest_post_card(&item)?;
            let number = item.current_episode.clone().unwrap_or_default();
            let label = card
                .latest_episode
                .clone()
                .unwrap_or_else(|| "Cập nhật".into());
            let episode = Episode {
                key: None,
                index: episode_number_value(Some(&number)).unwrap_or(0),
                label,
                episode_number: Some(number.clone()).filter(|value| !value.trim().is_empty()),
                title: None,
                thumbnail: None,
                quality: None,
                duration_seconds: None,
                url: Some(card.url.clone()),
                language: Some("vi".into()),
                date_uploaded_ms: None,
                locked: None,
                sources: Vec::new(),
            };
            Some(AnimeWithEpisode {
                anime: card,
                episode,
            })
        })
        .collect())
}

fn latest_post_card(item: &LatestPostJson) -> Option<MediaCard> {
    let link = item.link.clone().unwrap_or_default();
    let id = resolve_id(item.id.clone(), Some(&link));
    let title = item.title.clone().unwrap_or_default().trim().to_string();
    if id.is_empty() && title.is_empty() {
        return None;
    }
    let url = absolute_url(&link);
    let poster = normalize_image(item.image.clone());
    let titles = map_titles(item.titles.clone());
    let year = None;
    let status = item.status.clone().filter(|value| !value.trim().is_empty());
    let genres = genre_name_list(item.genres.clone());
    let episodes = parse_u32(item.episodes.as_deref()).filter(|value| *value > 0);
    let latest_episode = latest_label(item.current_episode.as_deref());
    let badges = badges_from(item.sub, item.dub, item.lang_subs.as_deref(), &[]);
    let extra_pairs: Vec<(&str, String)> = item
        .media_type
        .as_ref()
        .map(|value| vec![("type", value.trim().to_string())])
        .unwrap_or_default();
    Some(MediaCard {
        id,
        url: url.clone(),
        title: title.clone(),
        original_title: original_title_from(&title, &titles),
        titles,
        poster: poster.clone(),
        backdrop: poster,
        synopsis: item
            .description
            .clone()
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty()),
        latest_episode,
        badges,
        year,
        episode_count: episodes,
        rating: None,
        rating_count: None,
        status: status.clone(),
        status_kind: status_kind(status.as_deref()),
        content_rating: content_rating_from_label(item.badge_rating.as_deref()),
        genres,
        authors: None,
        studio: None,
        country: None,
        is_featured: None,
        views: parse_u64(item.post_view.as_deref()),
        next_episode_air_info: None,
        quality_tag: None,
        seasons: None,
        extra: extra(&url, &extra_pairs),
        source_id: Some(SOURCE_ID.to_string()),
        release_year: release_year_link(year),
        genre_links: None,
        author_links: None,
        studio_link: None,
        season_of: None,
        country_links: None,
        episodes: None,
    })
}

// ---------------------------------------------------------------------------
// Search & filter
// ---------------------------------------------------------------------------

#[derive(Debug, Default, Deserialize, Clone)]
struct GenreObj {
    #[serde(default, deserialize_with = "de_opt_string")]
    id: Option<String>,
    #[serde(default, deserialize_with = "de_opt_string")]
    name: Option<String>,
    #[serde(default, deserialize_with = "de_opt_string")]
    slug: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
struct CompanyJson {
    #[serde(default, deserialize_with = "de_opt_string")]
    name: Option<String>,
    #[serde(default)]
    titles: Option<HashMap<String, String>>,
    #[serde(default, deserialize_with = "de_opt_string")]
    slug: Option<String>,
}

impl CompanyJson {
    fn name(&self) -> Option<String> {
        if let Some(name) = self
            .name
            .as_deref()
            .map(str::trim)
            .filter(|name| !name.is_empty())
        {
            return Some(name.to_string());
        }
        if let Some(titles) = self.titles.as_ref() {
            if let Some(name) = titles
                .get("en")
                .or_else(|| titles.get("ja"))
                .or_else(|| titles.values().next())
                .map(|name| name.trim().to_string())
                .filter(|name| !name.is_empty())
            {
                return Some(name);
            }
        }
        self.slug
            .as_deref()
            .map(str::trim)
            .filter(|slug| !slug.is_empty())
            .map(|slug| slug.replace('-', " "))
    }
}

fn company_names(items: Option<&Vec<CompanyJson>>) -> Option<Vec<String>> {
    let names: Vec<String> = items
        .into_iter()
        .flatten()
        .filter_map(CompanyJson::name)
        .collect();
    if names.is_empty() {
        None
    } else {
        Some(names)
    }
}

#[derive(Debug, Default, Deserialize)]
struct FilterPostJson {
    #[serde(default, deserialize_with = "de_opt_string")]
    id: Option<String>,
    #[serde(default, deserialize_with = "de_opt_string")]
    title: Option<String>,
    #[serde(default, deserialize_with = "de_opt_string")]
    episodes: Option<String>,
    #[serde(
        rename = "current_episode",
        default,
        deserialize_with = "de_opt_string"
    )]
    current_episode: Option<String>,
    #[serde(default, deserialize_with = "de_opt_string")]
    status: Option<String>,
    #[serde(default, deserialize_with = "de_opt_string")]
    synopsis: Option<String>,
    #[serde(default, deserialize_with = "de_opt_string")]
    season: Option<String>,
    #[serde(default, deserialize_with = "de_opt_string")]
    year: Option<String>,
    #[serde(rename = "lang_subs", default, deserialize_with = "de_opt_string")]
    lang_subs: Option<String>,
    #[serde(default, deserialize_with = "de_opt_string")]
    poster: Option<String>,
    #[serde(default, deserialize_with = "de_opt_string")]
    views: Option<String>,
    #[serde(default, deserialize_with = "de_opt_string")]
    link: Option<String>,
    #[serde(default)]
    genres: Option<Vec<GenreObj>>,
    #[serde(default)]
    studios: Option<Vec<CompanyJson>>,
    #[serde(default)]
    producers: Option<Vec<CompanyJson>>,
}

#[derive(Debug, Default, Deserialize)]
struct PaginationJson {
    #[serde(default)]
    current_page: Option<u32>,
    #[serde(default)]
    last_page: Option<u32>,
}

#[derive(Debug, Default, Deserialize)]
struct FilterDataJson {
    #[serde(default)]
    posts: Vec<FilterPostJson>,
    #[serde(default)]
    pagination: PaginationJson,
}

#[derive(Debug, Deserialize)]
struct FilterRootJson {
    #[serde(default)]
    data: FilterDataJson,
}

pub struct PostPage {
    pub items: Vec<MediaCard>,
    pub has_more: bool,
}

pub fn map_filter_posts(body: &str) -> api::Result<PostPage> {
    let root: FilterRootJson = serde_json::from_str(body).map_err(|error| {
        api::PluginError::Parse(format!("filter response is not JSON: {error}"))
    })?;
    let items = root
        .data
        .posts
        .into_iter()
        .map(|post| filter_post_card(&post))
        .filter(|card| !card.id.is_empty() || !card.title.is_empty())
        .collect();
    let current = root.data.pagination.current_page.unwrap_or(1);
    let last = root.data.pagination.last_page.unwrap_or(current);
    Ok(PostPage {
        items,
        has_more: current < last,
    })
}

fn filter_post_card(item: &FilterPostJson) -> MediaCard {
    let link = item.link.clone().unwrap_or_default();
    let url = absolute_url(&link);
    let id = resolve_id(item.id.clone(), Some(&link));
    let title = item.title.clone().unwrap_or_default().trim().to_string();
    let year = parse_year(item.year.as_deref());
    let status = item.status.clone().filter(|value| !value.trim().is_empty());
    let (genres, genre_links) = genre_names_and_links(item.genres.as_ref());
    let studio = company_names(item.studios.as_ref()).and_then(|names| names.into_iter().next());
    let authors = company_names(item.producers.as_ref());
    let episodes = parse_u32(item.episodes.as_deref()).filter(|value| *value > 0);
    let badges = badges_from(None, None, item.lang_subs.as_deref(), &[]);
    let quality_tag = None;
    let extra_pairs: Vec<(&str, String)> = item
        .season
        .as_ref()
        .filter(|value| !value.trim().is_empty() && !value.eq_ignore_ascii_case("unknown"))
        .map(|value| vec![("season", value.trim().to_string())])
        .unwrap_or_default();
    MediaCard {
        id,
        url: url.clone(),
        title,
        original_title: None,
        titles: Vec::new(),
        poster: normalize_image(item.poster.clone()),
        backdrop: normalize_image(item.poster.clone()),
        synopsis: item
            .synopsis
            .clone()
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty()),
        latest_episode: latest_label(item.current_episode.as_deref()),
        badges,
        year,
        episode_count: episodes,
        rating: None,
        rating_count: None,
        status: status.clone(),
        status_kind: status_kind(status.as_deref()),
        content_rating: None,
        genres,
        authors,
        studio: studio.clone(),
        country: None,
        is_featured: None,
        views: parse_u64(item.views.as_deref()),
        next_episode_air_info: None,
        quality_tag,
        seasons: None,
        extra: extra(&url, &extra_pairs),
        source_id: Some(SOURCE_ID.to_string()),
        release_year: release_year_link(year),
        genre_links,
        author_links: None,
        studio_link: None,
        season_of: None,
        country_links: None,
        episodes: None,
    }
}

#[derive(Debug, Default, Deserialize)]
struct SearchResultJson {
    #[serde(default, deserialize_with = "de_opt_string")]
    id: Option<String>,
    #[serde(default, deserialize_with = "de_opt_string")]
    link: Option<String>,
    #[serde(default, deserialize_with = "de_opt_string")]
    title: Option<String>,
    #[serde(default)]
    titles: Option<Vec<TitleJson>>,
    #[serde(default, deserialize_with = "de_opt_string")]
    description: Option<String>,
    #[serde(default)]
    genres: Option<Vec<GenreObj>>,
    #[serde(default, deserialize_with = "de_opt_string")]
    image: Option<String>,
    #[serde(default, deserialize_with = "de_opt_bool")]
    sub: Option<bool>,
    #[serde(default, deserialize_with = "de_opt_bool")]
    dub: Option<bool>,
    #[serde(rename = "type", default, deserialize_with = "de_opt_string")]
    media_type: Option<String>,
    #[serde(default, deserialize_with = "de_opt_string")]
    episodes: Option<String>,
    #[serde(
        rename = "current_episode",
        default,
        deserialize_with = "de_opt_string"
    )]
    current_episode: Option<String>,
    #[serde(default, deserialize_with = "de_opt_string")]
    status: Option<String>,
    #[serde(default, deserialize_with = "de_opt_string")]
    year: Option<String>,
    #[serde(rename = "lang_subs", default, deserialize_with = "de_opt_string")]
    lang_subs: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
struct SearchRootJson {
    #[serde(default)]
    results: Vec<SearchResultJson>,
    #[serde(default)]
    has_more: Option<bool>,
    #[serde(default)]
    current_page: Option<u32>,
    #[serde(default)]
    total_pages: Option<u32>,
}

/// Client-side narrowing applied when a text search also carries filters.
#[derive(Debug, Default, Clone)]
pub struct SearchFilter {
    pub media_type: Option<String>,
    pub status: Option<String>,
    pub year: Option<u32>,
    pub genres: Vec<String>,
}

impl SearchFilter {
    pub fn is_narrowing(&self) -> bool {
        self.media_type.is_some()
            || self.status.is_some()
            || self.year.is_some()
            || !self.genres.is_empty()
    }

    fn matches(&self, item: &SearchResultJson) -> bool {
        if let Some(media_type) = &self.media_type {
            let candidate = item
                .media_type
                .as_deref()
                .unwrap_or("")
                .trim()
                .to_ascii_lowercase();
            if candidate != *media_type {
                return false;
            }
        }
        if let Some(status) = &self.status {
            let candidate = item.status.as_deref().unwrap_or("").to_ascii_lowercase();
            let matched = match status.as_str() {
                "ongoing" => {
                    candidate == "ongoing"
                        || candidate == "airing"
                        || candidate == "currently airing"
                }
                "completed" => {
                    candidate == "completed" || candidate == "finished" || candidate == "complete"
                }
                "upcoming" => {
                    candidate == "upcoming" || candidate == "not yet aired" || candidate.is_empty()
                }
                other => candidate == other,
            };
            if !matched {
                return false;
            }
        }
        if let Some(year) = self.year {
            if let Some(candidate) = item
                .year
                .as_deref()
                .and_then(|value| parse_year(Some(value)))
            {
                if candidate != year {
                    return false;
                }
            }
        }
        if !self.genres.is_empty() {
            let matches = item.genres.as_ref().is_some_and(|genres| {
                genres.iter().any(|genre| {
                    let id = genre.id.as_deref().unwrap_or("");
                    let slug = genre.slug.as_deref().unwrap_or("");
                    let name = genre.name.as_deref().unwrap_or("");
                    self.genres.iter().any(|wanted| {
                        wanted == id
                            || wanted.eq_ignore_ascii_case(slug)
                            || wanted.eq_ignore_ascii_case(name)
                    })
                })
            });
            if !matches {
                return false;
            }
        }
        true
    }
}

pub fn map_search_results(
    body: &str,
    keyword: &str,
    filter: &SearchFilter,
) -> api::Result<PostPage> {
    let root: SearchRootJson = serde_json::from_str(body).map_err(|error| {
        api::PluginError::Parse(format!("search response is not JSON: {error}"))
    })?;
    let items: Vec<MediaCard> = root
        .results
        .into_iter()
        .filter(|item| filter.matches(item))
        .map(|item| search_card(&item))
        .filter(|card| !card.id.is_empty() || !card.title.is_empty())
        .collect();
    let has_more = root.has_more.unwrap_or_else(|| {
        let current = root.current_page.unwrap_or(1);
        let total = root.total_pages.unwrap_or(current);
        current < total
    });
    let _ = keyword;
    Ok(PostPage { items, has_more })
}

fn search_card(item: &SearchResultJson) -> MediaCard {
    let link = item.link.clone().unwrap_or_default();
    let url = absolute_url(&link);
    let id = resolve_id(item.id.clone(), Some(&link));
    let title = item.title.clone().unwrap_or_default().trim().to_string();
    let titles = map_titles(item.titles.clone());
    let year = parse_year(item.year.as_deref());
    let status = item.status.clone().filter(|value| !value.trim().is_empty());
    let (genres, genre_links) = genre_names_and_links(item.genres.as_ref());
    let episodes = parse_u32(item.episodes.as_deref()).filter(|value| *value > 0);
    let badges = badges_from(item.sub, item.dub, item.lang_subs.as_deref(), &[]);
    let extra_pairs: Vec<(&str, String)> = item
        .media_type
        .as_ref()
        .map(|value| vec![("type", value.trim().to_string())])
        .unwrap_or_default();
    MediaCard {
        id,
        url: url.clone(),
        title: title.clone(),
        original_title: original_title_from(&title, &titles),
        titles,
        poster: normalize_image(item.image.clone()),
        backdrop: normalize_image(item.image.clone()),
        synopsis: item
            .description
            .clone()
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty()),
        latest_episode: latest_label(item.current_episode.as_deref()),
        badges,
        year,
        episode_count: episodes,
        rating: None,
        rating_count: None,
        status: status.clone(),
        status_kind: status_kind(status.as_deref()),
        content_rating: None,
        genres,
        authors: None,
        studio: None,
        country: None,
        is_featured: None,
        views: None,
        next_episode_air_info: None,
        quality_tag: None,
        seasons: None,
        extra: extra(&url, &extra_pairs),
        source_id: Some(SOURCE_ID.to_string()),
        release_year: release_year_link(year),
        genre_links,
        author_links: None,
        studio_link: None,
        season_of: None,
        country_links: None,
        episodes: None,
    }
}

// ---------------------------------------------------------------------------
// Detail & episodes
// ---------------------------------------------------------------------------

#[derive(Debug, Default, Deserialize)]
struct AiredJson {
    #[serde(default, deserialize_with = "de_opt_string")]
    from: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
struct EpisodesCountJson {
    #[serde(default, deserialize_with = "de_opt_string")]
    total: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
struct LatestEpisodeJson {
    #[serde(default, deserialize_with = "de_opt_string")]
    title: Option<String>,
    #[serde(rename = "episodeNumber", default, deserialize_with = "de_opt_string")]
    episode_number: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
struct VideoJson {
    #[serde(default, deserialize_with = "de_opt_string")]
    url: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
struct InfoDataJson {
    #[serde(default, deserialize_with = "de_opt_string")]
    id: Option<String>,
    #[serde(rename = "canonical_url", default, deserialize_with = "de_opt_string")]
    canonical_url: Option<String>,
    #[serde(default, deserialize_with = "de_opt_string")]
    title: Option<String>,
    #[serde(default)]
    titles: Option<Vec<TitleJson>>,
    #[serde(default, deserialize_with = "de_opt_string")]
    poster: Option<String>,
    #[serde(default, deserialize_with = "de_opt_string")]
    cover: Option<String>,
    #[serde(default, deserialize_with = "de_opt_string")]
    description: Option<String>,
    #[serde(rename = "type", default, deserialize_with = "de_opt_string")]
    media_type: Option<String>,
    #[serde(default, deserialize_with = "de_opt_string")]
    status: Option<String>,
    #[serde(default)]
    aired: Option<AiredJson>,
    #[serde(default, deserialize_with = "de_opt_string")]
    year: Option<String>,
    #[serde(default, deserialize_with = "de_opt_string")]
    views: Option<String>,
    #[serde(default, deserialize_with = "de_opt_string")]
    duration: Option<String>,
    #[serde(default, deserialize_with = "de_opt_string")]
    rating: Option<String>,
    #[serde(default, deserialize_with = "de_opt_string")]
    quality: Option<String>,
    #[serde(default, deserialize_with = "de_opt_string")]
    lang_subs: Option<String>,
    #[serde(default)]
    source_type: Option<Vec<String>>,
    #[serde(default)]
    episodes: Option<EpisodesCountJson>,
    #[serde(rename = "latestEpisodes", default)]
    latest_episodes: Option<Vec<LatestEpisodeJson>>,
    #[serde(default)]
    videos: Option<Vec<VideoJson>>,
    #[serde(default, deserialize_with = "de_opt_string")]
    mal_score: Option<String>,
    #[serde(rename = "malScore", default, deserialize_with = "de_opt_string")]
    mal_score_camel: Option<String>,
    #[serde(default, deserialize_with = "de_opt_string")]
    score: Option<String>,
    #[serde(default)]
    genres: Option<Vec<GenreObj>>,
    #[serde(default)]
    studios: Option<Vec<CompanyJson>>,
    #[serde(default)]
    producers: Option<Vec<CompanyJson>>,
}

#[derive(Debug, Deserialize)]
struct InfoRootJson {
    #[serde(default)]
    data: InfoDataJson,
}

pub fn map_info_detail(
    body: &str,
    requested_id: &str,
    fallback_url: &str,
) -> api::Result<MediaDetail> {
    let root: InfoRootJson = serde_json::from_str(body)
        .map_err(|error| api::PluginError::Parse(format!("info response is not JSON: {error}")))?;
    let data = root.data;
    let link = data
        .canonical_url
        .clone()
        .filter(|value| !value.trim().is_empty())
        .unwrap_or_else(|| fallback_url.to_string());
    let url = absolute_url(&link);
    let id = data
        .id
        .clone()
        .filter(|value| !value.trim().is_empty())
        .unwrap_or_else(|| requested_id.to_string());
    let title = data.title.clone().unwrap_or_default().trim().to_string();
    let titles = map_titles(data.titles);
    let year = parse_year(data.year.as_deref());
    let status = data.status.clone().filter(|value| !value.trim().is_empty());
    let (genres, genre_links) = genre_names_and_links(data.genres.as_ref());
    let genre_list = genres.clone().unwrap_or_default();
    let studio = company_names(data.studios.as_ref()).and_then(|names| names.into_iter().next());
    let authors = company_names(data.producers.as_ref());
    let poster = normalize_image(data.poster.clone());
    let backdrop = normalize_image(data.cover.clone()).or_else(|| poster.clone());
    let episode_count = data
        .episodes
        .as_ref()
        .and_then(|episodes| parse_u32(episodes.total.as_deref()))
        .filter(|value| *value > 0);
    let latest_episode = data
        .latest_episodes
        .as_ref()
        .and_then(|episodes| episodes.first())
        .and_then(|episode| {
            let number = episode
                .episode_number
                .as_deref()
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .or_else(|| {
                    episode
                        .title
                        .as_deref()
                        .map(str::trim)
                        .filter(|value| !value.is_empty())
                })?;
            Some(format!("Tập {number}"))
        });
    let score = parse_f64(data.score.as_deref())
        .filter(|value| *value > 0.0)
        .or_else(|| {
            parse_f64(
                data.mal_score
                    .as_deref()
                    .or(data.mal_score_camel.as_deref()),
            )
            .filter(|value| *value > 0.0)
        });
    let views = parse_u64(data.views.as_deref());
    let mut extra_badges = Vec::new();
    if let Some(source_types) = data.source_type.as_ref() {
        for source_type in source_types {
            if !source_type.trim().is_empty() {
                extra_badges.push(Some(source_type.trim().to_string()));
            }
        }
    }
    let badges = badges_from(None, None, data.lang_subs.as_deref(), &extra_badges);
    let content_rating = content_rating_from_label(data.rating.as_deref());
    let release_date = data
        .aired
        .as_ref()
        .and_then(|aired| aired.from.as_deref())
        .map(str::trim)
        .filter(|value| !value.is_empty() && !value.eq_ignore_ascii_case("unknown"))
        .map(str::to_string);
    let duration_seconds = data
        .duration
        .as_deref()
        .and_then(duration_seconds_from_text);
    let trailer_url = data
        .videos
        .as_ref()
        .and_then(|videos| videos.first())
        .and_then(|video| video.url.as_deref())
        .map(str::trim)
        .filter(|url| !url.is_empty())
        .map(str::to_string);
    let extra_pairs: Vec<(&str, String)> = data
        .media_type
        .as_ref()
        .map(|value| vec![("type", value.trim().to_string())])
        .unwrap_or_default();
    let card = MediaCard {
        id: id.clone(),
        url: url.clone(),
        title: title.clone(),
        original_title: original_title_from(&title, &titles),
        titles,
        poster: poster.clone(),
        backdrop: backdrop.clone(),
        synopsis: data
            .description
            .clone()
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty()),
        latest_episode,
        badges,
        year,
        episode_count,
        rating: score,
        rating_count: None,
        status: status.clone(),
        status_kind: status_kind(status.as_deref()),
        content_rating,
        genres: genres.clone(),
        authors: authors.clone(),
        studio: studio.clone(),
        country: None,
        is_featured: None,
        views,
        next_episode_air_info: None,
        quality_tag: data
            .quality
            .clone()
            .filter(|value| !value.trim().is_empty()),
        seasons: None,
        extra: extra(&url, &extra_pairs),
        source_id: Some(SOURCE_ID.to_string()),
        release_year: release_year_link(year),
        genre_links,
        author_links: None,
        studio_link: None,
        season_of: None,
        country_links: None,
        episodes: None,
    };
    let original_title = card.original_title.clone();
    let synopsis = card.synopsis.clone();
    let quality_tag = card.quality_tag.clone();
    let extra = card.extra.clone();
    Ok(MediaDetail {
        card,
        synopsis,
        genres: genre_list,
        country: None,
        year,
        status,
        status_kind: status_kind(data.status.as_deref()),
        director: None,
        cast: Vec::new(),
        authors,
        studio,
        rating: score,
        rating_count: None,
        content_rating,
        is_featured: None,
        views,
        next_episode_air_info: None,
        quality_tag,
        release_date,
        duration_seconds,
        trailer_url,
        original_title,
        episode_count,
        backdrop,
        seasons: Vec::new(),
        groups: Vec::new(),
        playable_episode_count: 0,
        extra,
    })
}

fn duration_seconds_from_text(text: &str) -> Option<i64> {
    let lower = text.to_ascii_lowercase();
    let number = lower
        .split(|c: char| !(c.is_ascii_digit() || c == '.'))
        .find(|part| !part.is_empty())
        .and_then(|part| part.parse::<f64>().ok())?;
    if lower.contains("hour") || lower.contains('h') {
        Some((number * 3600.0).round() as i64)
    } else if lower.contains("min") || lower.contains('m') {
        Some((number * 60.0).round() as i64)
    } else if lower.contains("sec") || lower.contains('s') {
        Some(number.round() as i64)
    } else {
        None
    }
}

#[derive(Debug, Default, Deserialize)]
struct TeamJson {
    #[serde(default, deserialize_with = "de_opt_string")]
    id: Option<String>,
    #[serde(default, deserialize_with = "de_opt_string")]
    team_name: Option<String>,
    #[serde(default)]
    groups: Vec<EpisodeGroupJson>,
}

#[derive(Debug, Default, Deserialize)]
struct EpisodeGroupJson {
    #[serde(default)]
    episodes: Vec<EpisodeJson>,
}

#[derive(Debug, Default, Deserialize)]
struct EpisodeJson {
    #[serde(default, deserialize_with = "de_opt_string")]
    id: Option<String>,
    #[serde(default, deserialize_with = "de_opt_string")]
    title: Option<String>,
    #[serde(default, deserialize_with = "de_opt_string")]
    number: Option<String>,
    #[serde(default, deserialize_with = "de_opt_string")]
    access_mode: Option<String>,
    #[serde(default, deserialize_with = "de_opt_string")]
    link: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
struct EpisodesRootJson {
    #[serde(default)]
    teams: Vec<TeamJson>,
    #[serde(default, deserialize_with = "de_opt_string")]
    total_episodes: Option<String>,
}

pub struct EpisodesMapping {
    pub groups: Vec<ServerGroup>,
    pub total_episodes: u32,
    pub playable_count: u32,
}

pub fn map_episode_groups(body: &str) -> api::Result<EpisodesMapping> {
    let root: EpisodesRootJson = serde_json::from_str(body).map_err(|error| {
        api::PluginError::Parse(format!("episodes response is not JSON: {error}"))
    })?;
    let mut groups = Vec::new();
    let mut total_episodes = 0u32;
    for (team_index, team) in root.teams.into_iter().enumerate() {
        let raw_label = team.team_name.as_deref().map(str::trim).unwrap_or("");
        let label = if raw_label.is_empty() || raw_label.eq_ignore_ascii_case("unknown") {
            "Vietsub".to_string()
        } else {
            raw_label.to_string()
        };
        let lower_label = label.to_lowercase();
        let is_dub = lower_label.contains("thuyết minh")
            || lower_label.contains("thuyet minh")
            || lower_label.contains("lồng tiếng")
            || lower_label.contains("long tieng")
            || lower_label.contains("dub");
        let mut episodes = Vec::new();
        for group in team.groups {
            for episode in group.episodes {
                let number = episode.number.clone();
                let index = parse_u32(number.as_deref())
                    .or_else(|| {
                        episode
                            .title
                            .as_deref()
                            .and_then(|title| parse_u32(Some(title)))
                    })
                    .unwrap_or((episodes.len() as u32) + 1);
                let label_text = episode
                    .title
                    .as_deref()
                    .map(str::trim)
                    .filter(|value| !value.is_empty())
                    .map(str::to_string)
                    .or_else(|| number.clone())
                    .unwrap_or_else(|| index.to_string());
                let episode_number = number.clone().or_else(|| {
                    episode
                        .title
                        .as_deref()
                        .and_then(|title| parse_u32(Some(title)))
                        .map(|value| value.to_string())
                });
                let link = episode.link.clone().unwrap_or_default();
                let episode_id = episode.id.clone().or_else(|| id_from_link(&link));
                let locked = episode
                    .access_mode
                    .as_deref()
                    .map(|mode| !mode.trim().eq_ignore_ascii_case("public"));
                episodes.push(Episode {
                    key: episode_id.filter(|value| !value.trim().is_empty()),
                    index,
                    label: label_text,
                    episode_number,
                    title: None,
                    thumbnail: None,
                    quality: None,
                    duration_seconds: None,
                    url: Some(absolute_url(&link)).filter(|url| !url.is_empty()),
                    language: Some("vi".into()),
                    date_uploaded_ms: None,
                    locked,
                    sources: Vec::new(),
                });
            }
        }
        if episodes.is_empty() {
            continue;
        }
        total_episodes += episodes.len() as u32;
        groups.push(ServerGroup {
            key: team
                .id
                .filter(|value| !value.trim().is_empty())
                .map(|value| value.trim().to_string()),
            label,
            provider: None,
            quality: None,
            language: Some("vi".into()),
            is_dub: Some(is_dub),
            sort_index: Some(team_index as u32),
            episodes,
        });
    }
    let declared_total = parse_u32(root.total_episodes.as_deref())
        .filter(|value| *value > 0)
        .unwrap_or(total_episodes);
    let playable_count = total_episodes;
    let _ = root.total_episodes;
    Ok(EpisodesMapping {
        groups,
        total_episodes: declared_total.max(total_episodes),
        playable_count,
    })
}

// ---------------------------------------------------------------------------
// Watch / streams
// ---------------------------------------------------------------------------

#[derive(Debug, Default, Deserialize)]
struct SkipRangeJson {
    #[serde(default, deserialize_with = "de_opt_f64")]
    start: Option<f64>,
    #[serde(default, deserialize_with = "de_opt_f64")]
    end: Option<f64>,
}

#[derive(Debug, Default, Deserialize)]
struct SkipTimesJson {
    #[serde(default)]
    intro: Option<SkipRangeJson>,
    #[serde(default)]
    outro: Option<SkipRangeJson>,
}

#[derive(Debug, Default, Deserialize)]
struct SubtitleJson {
    #[serde(default, deserialize_with = "de_opt_string")]
    file: Option<String>,
    #[serde(default, deserialize_with = "de_opt_string")]
    label: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
struct StreamJson {
    #[serde(rename = "is_default", default, deserialize_with = "de_opt_bool")]
    is_default: Option<bool>,
    #[serde(default, deserialize_with = "de_opt_string")]
    quality: Option<String>,
    #[serde(default, deserialize_with = "de_opt_string")]
    url: Option<String>,
    #[serde(default, deserialize_with = "de_opt_string")]
    server_name: Option<String>,
    #[serde(default)]
    subtitles: Option<Vec<SubtitleJson>>,
    #[serde(rename = "player_type", default, deserialize_with = "de_opt_string")]
    player_type: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
struct WatchRootJson {
    #[serde(default, deserialize_with = "de_opt_string")]
    id: Option<String>,
    #[serde(default, deserialize_with = "de_opt_string")]
    title: Option<String>,
    #[serde(default, deserialize_with = "de_opt_string")]
    number: Option<String>,
    #[serde(default)]
    skip_times: Option<SkipTimesJson>,
    #[serde(default)]
    streams: Vec<StreamJson>,
    #[serde(default)]
    access_mode: Option<Value>,
}

pub struct ParsedWatch {
    pub streams: Vec<StreamSource>,
    pub episode_label: Option<String>,
    pub locked: bool,
    pub access_message: Option<String>,
}

pub fn map_watch(body: &str) -> api::Result<ParsedWatch> {
    let root: WatchRootJson = serde_json::from_str(body)
        .map_err(|error| api::PluginError::Parse(format!("watch response is not JSON: {error}")))?;
    let (locked, access_message) = access_mode_info(root.access_mode.as_ref());
    let intro = root
        .skip_times
        .as_ref()
        .and_then(|times| times.intro.as_ref())
        .and_then(skip_range);
    let outro = root
        .skip_times
        .as_ref()
        .and_then(|times| times.outro.as_ref())
        .and_then(skip_range);
    let mut mapped: Vec<(bool, usize, StreamSource)> = root
        .streams
        .iter()
        .enumerate()
        .filter_map(|(index, stream)| {
            let source = map_stream(stream, intro, outro)?;
            Some((stream.is_default.unwrap_or(false), index, source))
        })
        .collect();
    mapped.sort_by_key(|(is_default, index, _)| (if *is_default { 0u8 } else { 1u8 }, *index));
    let streams = mapped.into_iter().map(|(_, _, source)| source).collect();
    let episode_label = root
        .title
        .filter(|value| !value.trim().is_empty())
        .or_else(|| root.number.filter(|value| !value.trim().is_empty()));
    let _ = root.id;
    Ok(ParsedWatch {
        streams,
        episode_label,
        locked,
        access_message,
    })
}

fn access_mode_info(value: Option<&Value>) -> (bool, Option<String>) {
    match value {
        Some(Value::Object(map)) => {
            let code = map
                .get("code")
                .and_then(Value::as_str)
                .unwrap_or("public")
                .trim();
            let message = map
                .get("message")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|message| !message.is_empty())
                .map(str::to_string);
            (
                !code.eq_ignore_ascii_case("public") && !code.is_empty(),
                message,
            )
        }
        Some(Value::String(code)) => {
            let code = code.trim();
            (
                !code.eq_ignore_ascii_case("public") && !code.is_empty(),
                None,
            )
        }
        _ => (false, None),
    }
}

fn skip_range(range: &SkipRangeJson) -> Option<TimeRange> {
    let start = range.start?;
    let end = range.end?;
    if !start.is_finite() || !end.is_finite() || end <= start {
        return None;
    }
    Some(TimeRange {
        start_ms: (start * 1000.0).round() as i64,
        end_ms: (end * 1000.0).round() as i64,
    })
}

fn map_stream(
    stream: &StreamJson,
    intro: Option<TimeRange>,
    outro: Option<TimeRange>,
) -> Option<StreamSource> {
    let raw_url = stream.url.as_deref()?.trim();
    if raw_url.is_empty() {
        return None;
    }
    let url = absolute_url(raw_url);
    let player_type = stream.player_type.as_deref().unwrap_or("");
    let kind = classify_stream(player_type, &url);
    let video_id = if kind == StreamKind::Youtube {
        youtube_id(&url)
    } else {
        None
    };
    let subtitles: Vec<SubtitleInfo> = stream
        .subtitles
        .as_ref()
        .into_iter()
        .flatten()
        .filter_map(|subtitle| {
            let file = subtitle.file.as_deref()?.trim();
            if file.is_empty() {
                return None;
            }
            let label = subtitle.label.clone();
            let language = subtitle_language(label.as_deref());
            Some(SubtitleInfo {
                url: absolute_url(file),
                language,
                label,
                headers: Vec::new(),
            })
        })
        .collect();
    let language = Some("vi".to_string());
    Some(StreamSource {
        kind,
        url,
        name: stream
            .server_name
            .clone()
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty()),
        quality: stream
            .quality
            .clone()
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty()),
        language,
        video_id,
        referer: None,
        user_agent: None,
        headers: Vec::new(),
        is_content: None,
        subtitles: if subtitles.is_empty() {
            None
        } else {
            Some(subtitles)
        },
        intro,
        outro,
        dub: None,
        dub_fallback_url: None,
        hint: PlaybackHint::default(),
    })
}

fn classify_stream(player_type: &str, url: &str) -> StreamKind {
    let player_type = player_type.to_ascii_lowercase();
    let lower_url = url.to_ascii_lowercase();
    if player_type.contains("youtube")
        || lower_url.contains("youtube.com")
        || lower_url.contains("youtu.be")
    {
        return StreamKind::Youtube;
    }
    if player_type.contains("hls")
        || player_type.contains("jwplayer")
        || lower_url.contains(".m3u8")
    {
        return StreamKind::Hls;
    }
    let path = lower_url.split(['?', '#']).next().unwrap_or(&lower_url);
    if path.ends_with(".mp4")
        || path.ends_with(".webm")
        || path.ends_with(".m4v")
        || path.ends_with(".mov")
        || player_type.contains("direct")
        || player_type.contains("mp4")
    {
        return StreamKind::Direct;
    }
    StreamKind::Embed
}

fn youtube_id(url: &str) -> Option<String> {
    if let Some(rest) = url.split("youtu.be/").nth(1) {
        let id = rest.split(['?', '&', '/']).next()?.trim();
        if !id.is_empty() {
            return Some(id.to_string());
        }
    }
    if let Some(rest) = url.split("v=").nth(1) {
        let id = rest.split(['&', '#']).next()?.trim();
        if !id.is_empty() {
            return Some(id.to_string());
        }
    }
    if let Some(rest) = url.split("/embed/").nth(1) {
        let id = rest.split(['?', '&', '/']).next()?.trim();
        if !id.is_empty() {
            return Some(id.to_string());
        }
    }
    if let Some(rest) = url.split("/shorts/").nth(1) {
        let id = rest.split(['?', '&', '/']).next()?.trim();
        if !id.is_empty() {
            return Some(id.to_string());
        }
    }
    None
}

fn subtitle_language(label: Option<&str>) -> String {
    let label = label.unwrap_or("").trim();
    let lower = label.to_lowercase();
    match lower.as_str() {
        "tiếng việt" | "tieng viet" | "vietnamese" | "vi" | "vietsub" => "vi".into(),
        "english" | "en" => "en".into(),
        "indonesian" | "id" => "id".into(),
        "malay" | "ms" => "ms".into(),
        "thai" | "th" => "th".into(),
        "japanese" | "ja" | "jp" => "ja".into(),
        "korean" | "ko" => "ko".into(),
        "chinese" | "zh" => "zh".into(),
        _ if !lower.is_empty() => lower.replace(' ', "-"),
        _ => "und".into(),
    }
}

pub fn resolve_stream_from_watch(
    parsed: ParsedWatch,
    fallback_episode_label: &str,
    group_label: &str,
    episode_number: &str,
) -> api::Result<ResolvedStream> {
    if parsed.streams.is_empty() {
        if parsed.locked {
            let message = parsed
                .access_message
                .unwrap_or_else(|| "this episode is locked by the source".into());
            return Err(api::PluginError::PermissionDenied {
                action: "resolve_stream".into(),
                message,
            });
        }
        return Err(api::PluginError::NoStream(format!(
            "episode {episode_number} has no playable stream"
        )));
    }
    let mut iter = parsed.streams.into_iter();
    let source = iter.next().expect("checked non-empty");
    Ok(ResolvedStream {
        episode_label: parsed
            .episode_label
            .unwrap_or_else(|| fallback_episode_label.to_string()),
        group_label: group_label.to_string(),
        source,
        alternatives: iter.collect(),
    })
}

// ---------------------------------------------------------------------------
// Recommendations & genres
// ---------------------------------------------------------------------------

#[derive(Debug, Default, Deserialize)]
struct RecommendationJson {
    #[serde(default, deserialize_with = "de_opt_string")]
    id: Option<String>,
    #[serde(default, deserialize_with = "de_opt_string")]
    title: Option<String>,
    #[serde(default)]
    titles: Option<Vec<TitleJson>>,
    #[serde(default, deserialize_with = "de_opt_string")]
    description: Option<String>,
    #[serde(default, deserialize_with = "de_opt_string")]
    link: Option<String>,
    #[serde(default, deserialize_with = "de_opt_string")]
    poster: Option<String>,
    #[serde(rename = "type", default, deserialize_with = "de_opt_string")]
    media_type: Option<String>,
    #[serde(default, deserialize_with = "de_opt_string")]
    year: Option<String>,
    #[serde(rename = "legacy_id", default, deserialize_with = "de_opt_string")]
    legacy_id: Option<String>,
}

pub fn map_recommendations(
    body: &str,
    current_id: &str,
    limit: u32,
) -> api::Result<Vec<MediaCard>> {
    let root: DataList<RecommendationJson> = serde_json::from_str(body).map_err(|error| {
        api::PluginError::Parse(format!("recommendations response is not JSON: {error}"))
    })?;
    let limit = limit.clamp(1, 30) as usize;
    Ok(root
        .data
        .into_iter()
        .filter_map(|item| recommendation_card(&item))
        .filter(|card| card.id != current_id)
        .take(limit)
        .collect())
}

fn recommendation_card(item: &RecommendationJson) -> Option<MediaCard> {
    let link = item.link.clone().unwrap_or_default();
    let id = resolve_id(
        item.id.clone().or_else(|| item.legacy_id.clone()),
        Some(&link),
    );
    let title = item.title.clone().unwrap_or_default().trim().to_string();
    if id.is_empty() && title.is_empty() {
        return None;
    }
    let url = absolute_url(&link);
    let titles = map_titles(item.titles.clone());
    let year = parse_year(item.year.as_deref());
    let poster = normalize_image(item.poster.clone());
    let badges = item
        .media_type
        .as_ref()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
        .into_iter()
        .collect();
    Some(MediaCard {
        id,
        url: url.clone(),
        title: title.clone(),
        original_title: original_title_from(&title, &titles),
        titles,
        poster: poster.clone(),
        backdrop: poster,
        synopsis: item
            .description
            .clone()
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty()),
        latest_episode: None,
        badges,
        year,
        episode_count: None,
        rating: None,
        rating_count: None,
        status: None,
        status_kind: None,
        content_rating: None,
        genres: None,
        authors: None,
        studio: None,
        country: None,
        is_featured: None,
        views: None,
        next_episode_air_info: None,
        quality_tag: None,
        seasons: None,
        extra: extra(&url, &[]),
        source_id: Some(SOURCE_ID.to_string()),
        release_year: release_year_link(year),
        genre_links: None,
        author_links: None,
        studio_link: None,
        season_of: None,
        country_links: None,
        episodes: None,
    })
}

#[derive(Debug, Clone)]
pub struct GenreOption {
    pub id: String,
    pub name: String,
    pub category: String,
    pub posts_count: Option<u64>,
}

#[derive(Debug, Default, Deserialize)]
struct GenreJson {
    #[serde(default, deserialize_with = "de_opt_string")]
    id: Option<String>,
    #[serde(default, deserialize_with = "de_opt_string")]
    name: Option<String>,
    #[serde(default, deserialize_with = "de_opt_string")]
    category: Option<String>,
    #[serde(default, deserialize_with = "de_opt_string")]
    posts_count: Option<String>,
}

pub fn map_genres(body: &str) -> api::Result<Vec<GenreOption>> {
    let items: Vec<GenreJson> = serde_json::from_str(body).map_err(|error| {
        api::PluginError::Parse(format!("genres response is not JSON: {error}"))
    })?;
    Ok(items
        .into_iter()
        .filter_map(|item| {
            let id = item.id?.trim().to_string();
            let name = item.name?.trim().to_string();
            if id.is_empty() || name.is_empty() {
                return None;
            }
            let category = item.category.unwrap_or_default().trim().to_string();
            let posts_count = parse_u64(item.posts_count.as_deref());
            Some(GenreOption {
                id,
                name,
                category,
                posts_count,
            })
        })
        .collect())
}

/// Build a search page from a raw filter/search page for callers that only
/// need the standard DTO. Kept here to keep mapping helpers self-contained.
pub fn empty_search_page(query: &str) -> SearchPage {
    SearchPage {
        query: query.to_string(),
        items: Vec::new(),
        has_more: false,
    }
}

/// Helper used by provider to expose the search filter without duplicating
/// endpoint-specific mapping.
pub fn search_page_from_post_page(query: String, page: PostPage) -> SearchPage {
    SearchPage {
        query,
        items: page.items,
        has_more: page.has_more,
    }
}

/// `id_from_link` is useful for resolving episode keys from watch links.
pub fn episode_id_from_url(url: &str) -> Option<String> {
    id_from_link(url)
}

/// Re-export for callers that want to inspect watch metadata without streams.
pub fn watch_is_locked(body: &str) -> Option<String> {
    let root: WatchRootJson = serde_json::from_str(body).ok()?;
    let (locked, message) = access_mode_info(root.access_mode.as_ref());
    if locked {
        None
    } else {
        message.or_else(|| Some("locked".into()))
    }
}
