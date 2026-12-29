//! HTML/JSON scraping for `asup.autos`.
//!
//! The source is a Blogger blog, so every list-shaped thing we need already exists
//! as structured data:
//!
//! * `feeds/posts/default` — Atom JSON, one entry per post, and the entry body
//!   already contains the `[id] … [/id]` episode payload. One request can describe
//!   a whole detail page, no HTML parsing needed.
//! * `/search?q=` — HTML results, used only when the feed search has no hits.
//!
//! Nothing here touches the DOM the site gates behind its browser check: the gate
//! is client-side JavaScript that replaces `body`, while the payload lives in the
//! HTML/feed the server sends.

use api::{
    AnimeStatus, CategoryLink, ContentRating, FilterValue, KeyValue, LocalizedTitle, MediaCard, PluginError, Result,
};

pub const BASE_URL: &str = "https://www.asup.autos";

/// Wrap genre names into multi-select filter category links.
pub fn genre_links(names: impl IntoIterator<Item = String>) -> Vec<CategoryLink> {
    names
        .into_iter()
        .filter(|name| !name.trim().is_empty())
        .map(|name| CategoryLink {
            filters: vec![FilterValue::MultiSelect {
                id: "genre".to_string(),
                included: vec![name.clone()],
                excluded: Vec::new(),
            }],
            name,
        })
        .collect()
}

/// Wrap plain names into single-select filter category links for `kind`
/// (`year`, `author`, `studio`, `country`, ...).
pub fn select_links(kind: &str, names: impl IntoIterator<Item = String>) -> Vec<CategoryLink> {
    names
        .into_iter()
        .filter(|name| !name.trim().is_empty())
        .map(|name| CategoryLink {
            filters: vec![FilterValue::Select {
                id: kind.to_string(),
                value: name.clone(),
            }],
            name,
        })
        .collect()
}

/// Wrap an optional plain name into a single-select category link.
pub fn select_link(kind: &str, name: Option<String>) -> Option<CategoryLink> {
    name.filter(|value| !value.trim().is_empty())
        .map(|name| CategoryLink {
            filters: vec![FilterValue::Select {
                id: kind.to_string(),
                value: name.clone(),
            }],
            name,
        })
}

/// Split the site's `Vietnamese -- Japanese (year) [Tập 06 Thuyết Minh]` title.
pub fn split_title(raw: &str) -> (Option<String>, Option<String>, Option<u32>, Option<String>) {
    let raw = raw.trim();
    let (vn, rest) = match raw.split_once(" -- ") {
        Some((vn, rest)) => (Some(vn.trim().to_string()), rest.trim()),
        None => (None, raw),
    };

    // Episode label lives in the trailing brackets.
    let (rest, episode) = match (rest.rfind('['), rest.ends_with(']')) {
        (Some(start), true) => (
            rest[..start].trim(),
            Some(rest[start + 1..rest.len() - 1].trim().to_string()),
        ),
        _ => (rest, None),
    };

    // Year is the first `(1999)` style group in the remainder.
    let (rest, year) = extract_year(rest);
    let en = if rest.is_empty() { None } else { Some(rest) };

    (vn, en, year, episode)
}

/// Converts the source's two title parts into explicit language-tagged entries.
pub fn titles_from_split(vn: Option<String>, en: Option<String>) -> Vec<LocalizedTitle> {
    let mut titles = Vec::new();
    if let Some(title) = vn.filter(|value| !value.trim().is_empty()) {
        titles.push(LocalizedTitle {
            language: Some("vi".to_string()),
            title: title.trim().to_string(),
        });
    }
    if let Some(title) = en.filter(|value| !value.trim().is_empty()) {
        titles.push(LocalizedTitle {
            language: Some("en".to_string()),
            title: title.trim().to_string(),
        });
    }
    titles
}

fn extract_year(text: &str) -> (String, Option<u32>) {
    for (start, _) in text.match_indices('(') {
        let Some(rel_end) = text[start..].find(')') else {
            continue;
        };
        let inner = &text[start + 1..start + rel_end];
        if inner.len() == 4 {
            if let Ok(year) = inner.parse::<u32>() {
                if (1950..=2100).contains(&year) {
                    let cleaned = format!("{}{}", &text[..start], &text[start + rel_end + 1..]);
                    return (cleaned.trim().to_string(), Some(year));
                }
            }
        }
    }
    (text.to_string(), None)
}

/// Pull the numeric episode number out of `"Tập 06 Thuyết Minh"`.
pub fn episode_number(label: &str) -> Option<u32> {
    let lower = label.to_lowercase();
    let after = lower.find("tập").map(|i| &label[i + "tập".len()..])?;
    let digits: String = after
        .trim_start()
        .chars()
        .take_while(|c| c.is_ascii_digit())
        .collect();
    digits.parse().ok()
}

/// `Thuyết Minh`, `Vietsub`, … from the brackets or path.
pub fn badges_from(title: &str, episode: Option<&str>) -> Vec<String> {
    let mut badges = Vec::new();
    let haystack = format!(
        "{} {}",
        title.to_lowercase(),
        episode.unwrap_or_default().to_lowercase()
    );
    for (needle, label) in [
        ("thuyết minh", "Thuyết Minh"),
        ("thuyet minh", "Thuyết Minh"),
        ("vietsub", "Vietsub"),
        ("lồng tiếng", "Lồng Tiếng"),
        ("raw", "Raw"),
    ] {
        if haystack.contains(needle) && !badges.iter().any(|b: &String| b == label) {
            badges.push(label.to_string());
        }
    }
    badges
}

/// A page/fragment wrapped once so callers can read several metadata blocks
/// without re-parsing the same HTML each time (important inside wasm, where
/// fuel is budgeted per call). The scanner is deliberately string-based: the
/// post template's blocks are simple `<div id="…">` fragments and skipping a
/// full HTML5 tree builder keeps the wasm plugin small and fast.
const META_IDS: &[&str] = &[
    "tenviet",
    "tenanh",
    "noidung",
    "theloai",
    "stt",
    "tacgia",
    "studio",
    "quocgia",
    "lichchieu",
    "time",
    "daodien",
    "dienvien",
];

pub struct ParsedHtml<'a> {
    html: &'a str,
    blocks: Vec<Option<String>>,
    poster: Option<String>,
    /// Explicit post artwork (`img.post-thumbnail`) wins over the first
    /// content image so site chrome such as the Blogger header logo never
    /// leaks into cards built from full detail pages.
    preferred_poster: Option<String>,
}

impl<'a> ParsedHtml<'a> {
    pub fn parse(html: &'a str) -> Self {
        let mut parsed = Self {
            html,
            blocks: vec![None; META_IDS.len()],
            poster: None,
            preferred_poster: None,
        };
        parsed.scan(html);
        parsed
    }

    pub fn parse_fragment(html: &'a str) -> Self {
        Self::parse(html)
    }

    fn scan(&mut self, html: &str) {
        let bytes = html.as_bytes();
        let mut offset = 0;
        while offset < bytes.len() {
            let Some(rel) = html[offset..].find('<') else {
                break;
            };
            let start = offset + rel;
            let next = start + 1;
            if next >= bytes.len() {
                break;
            }
            let tag_first = bytes[next].to_ascii_lowercase();
            if tag_first == b'!' {
                if html[start..].starts_with("<!--") {
                    offset = html[start + 4..]
                        .find("-->")
                        .map(|end| start + 4 + end + 3)
                        .unwrap_or(bytes.len());
                } else {
                    offset = tag_end(html, next).map(|end| end + 1).unwrap_or(start + 1);
                }
                continue;
            }
            if tag_first == b'/' || tag_first == b'?' {
                offset = tag_end(html, next).map(|end| end + 1).unwrap_or(start + 1);
                continue;
            }
            if !tag_first.is_ascii_alphabetic() {
                offset = start + 1;
                continue;
            }
            let tail = &html[start..];
            if starts_ascii_ci(tail, "<script") && tag_boundary(html, start + 7) {
                match skip_raw_element(html, start, "script") {
                    Some(next_offset) => offset = next_offset,
                    None => break,
                }
                continue;
            }
            if starts_ascii_ci(tail, "<style") && tag_boundary(html, start + 6) {
                match skip_raw_element(html, start, "style") {
                    Some(next_offset) => offset = next_offset,
                    None => break,
                }
                continue;
            }
            let Some(end) = tag_end(html, next) else {
                offset = start + 1;
                continue;
            };
            if tag_first == b'd' && starts_ascii_ci(tail, "<div") && tag_boundary(html, start + 4) {
                let tag = &html[start..=end];
                if let Some(id) = attr_value(tag, "id") {
                    if let Some(index) = META_IDS.iter().position(|wanted| *wanted == id) {
                        if self.blocks[index].is_none() {
                            let content_start = end + 1;
                            let content_end =
                                matching_div_end(html, content_start).unwrap_or(html.len());
                            let content = &html[content_start..content_end];
                            let cleaned = collapse_whitespace(&html_text(content));
                            // The template uses `???` / `N/A` as placeholders.
                            let cleaned = cleaned.trim_matches(['?', ' ']).trim();
                            if !cleaned.is_empty() && !cleaned.eq_ignore_ascii_case("n/a") {
                                self.blocks[index] = Some(cleaned.to_string());
                            }
                        }
                    }
                }
            } else if tag_first == b'i'
                && starts_ascii_ci(tail, "<img")
                && tag_boundary(html, start + 4)
                && (self.poster.is_none() || self.preferred_poster.is_none())
            {
                let tag = &html[start..=end];
                if let Some(src) = attr_value(tag, "src").or_else(|| attr_value(tag, "data-src")) {
                    if src.starts_with("http") && !is_site_chrome_image(tag, src) {
                        let url = upgrade_blogger_image(&decode_entities(src));
                        let class = attr_value(tag, "class").unwrap_or_default();
                        if contains_ascii_ci(class, "post-thumbnail") {
                            if self.preferred_poster.is_none() {
                                self.preferred_poster = Some(url);
                            }
                        } else if self.poster.is_none() {
                            self.poster = Some(url);
                        }
                    }
                }
            }
            offset = end + 1;
        }
    }

    /// Read one of the hidden `<div id="…">` metadata blocks.
    pub fn meta_block(&self, id: &str) -> Option<String> {
        if let Some(index) = META_IDS.iter().position(|wanted| *wanted == id) {
            // The single scan already looked at every real div; a missing
            // known block must not trigger a full-document rescan (which is
            // costly on 300 KB detail pages inside the wasm fuel budget).
            return self.blocks[index].clone();
        }
        let content = find_div_by_id(self.html, id)?;
        let cleaned = collapse_whitespace(&html_text(content));
        let cleaned = cleaned.trim_matches(['?', ' ']).trim();
        if cleaned.is_empty() || cleaned.eq_ignore_ascii_case("n/a") {
            None
        } else {
            Some(cleaned.to_string())
        }
    }

    /// Post artwork inside this document, preferring the template's
    /// `post-thumbnail` over incidental images.
    pub fn poster(&self) -> Option<String> {
        self.preferred_poster
            .clone()
            .or_else(|| self.poster.clone())
    }
}

/// First poster-looking image inside a Blogger entry body.
pub fn poster_from_content(html: &str) -> Option<String> {
    ParsedHtml::parse_fragment(html).poster()
}

fn contains_ascii_ci(haystack: &str, needle: &str) -> bool {
    if needle.is_empty() {
        return true;
    }
    let haystack = haystack.as_bytes();
    let needle = needle.as_bytes();
    if haystack.len() < needle.len() {
        return false;
    }
    haystack
        .windows(needle.len())
        .any(|window| window.iter().zip(needle).all(|(a, b)| a.eq_ignore_ascii_case(b)))
}

fn is_site_chrome_image(tag: &str, src: &str) -> bool {
    let class = attr_value(tag, "class").unwrap_or_default();
    let id = attr_value(tag, "id").unwrap_or_default();
    let alt = attr_value(tag, "alt").unwrap_or_default();
    id.to_ascii_lowercase().contains("headerimg")
        || contains_ascii_ci(class, "logo")
        || contains_ascii_ci(class, "header")
        || contains_ascii_ci(class, "avatar")
        || alt.to_ascii_lowercase().contains("asupnimer")
        || alt.to_ascii_lowercase().contains("logo")
        || src.to_ascii_lowercase().contains("/logo")
}

fn starts_ascii_ci(text: &str, prefix: &str) -> bool {
    let bytes = text.as_bytes();
    let prefix = prefix.as_bytes();
    bytes.len() >= prefix.len()
        && bytes[..prefix.len()]
            .iter()
            .zip(prefix)
            .all(|(a, b)| a.eq_ignore_ascii_case(b))
}

fn tag_boundary(html: &str, pos: usize) -> bool {
    matches!(
        html[pos..].chars().next(),
        Some(c) if c.is_ascii_whitespace() || c == '>' || c == '/'
    )
}

fn tag_end(html: &str, start: usize) -> Option<usize> {
    let bytes = html.as_bytes();
    let mut quote: Option<u8> = None;
    let mut index = start;
    while index < bytes.len() {
        let byte = bytes[index];
        match quote {
            Some(active) => {
                if byte == active {
                    quote = None;
                }
            }
            None => match byte {
                b'"' | b'\'' => quote = Some(byte),
                b'>' => return Some(index),
                _ => {}
            },
        }
        index += 1;
    }
    None
}

fn attr_value<'a>(tag: &'a str, wanted: &str) -> Option<&'a str> {
    let bytes = tag.as_bytes();
    let mut index = 0;
    // Skip the tag name.
    while index < bytes.len() && !bytes[index].is_ascii_whitespace() && bytes[index] != b'>' {
        index += 1;
    }
    while index < bytes.len() {
        while index < bytes.len() && bytes[index].is_ascii_whitespace() {
            index += 1;
        }
        if index >= bytes.len() || bytes[index] == b'/' || bytes[index] == b'>' {
            break;
        }
        let name_start = index;
        while index < bytes.len()
            && !bytes[index].is_ascii_whitespace()
            && bytes[index] != b'='
            && bytes[index] != b'>'
            && bytes[index] != b'/'
        {
            index += 1;
        }
        let name = &tag[name_start..index];
        while index < bytes.len() && bytes[index].is_ascii_whitespace() {
            index += 1;
        }
        let mut value = "";
        if index < bytes.len() && bytes[index] == b'=' {
            index += 1;
            while index < bytes.len() && bytes[index].is_ascii_whitespace() {
                index += 1;
            }
            if index < bytes.len() {
                let quote = bytes[index];
                if quote == b'"' || quote == b'\'' {
                    index += 1;
                    let value_start = index;
                    while index < bytes.len() && bytes[index] != quote {
                        index += 1;
                    }
                    value = &tag[value_start..index];
                    if index < bytes.len() {
                        index += 1;
                    }
                } else {
                    let value_start = index;
                    while index < bytes.len()
                        && !bytes[index].is_ascii_whitespace()
                        && bytes[index] != b'>'
                    {
                        index += 1;
                    }
                    value = &tag[value_start..index];
                }
            }
        }
        if name.eq_ignore_ascii_case(wanted) && !value.is_empty() {
            return Some(value);
        }
    }
    None
}

fn find_div_by_id<'a>(html: &'a str, id: &str) -> Option<&'a str> {
    let mut offset = 0;
    while let Some(rel) = html[offset..].find("<div") {
        let start = offset + rel;
        // `<div` must be a real tag name, not `<divider`.
        let after = start + 4;
        let boundary = html[after..].chars().next();
        let is_tag = matches!(boundary, Some(c) if c.is_ascii_whitespace() || c == '>');
        if !is_tag {
            offset = after;
            continue;
        }
        let end = tag_end(html, after)?;
        let tag = &html[start..=end];
        if attr_value(tag, "id") == Some(id) {
            let content_start = end + 1;
            let content_end = matching_div_end(html, content_start).unwrap_or(html.len());
            return Some(&html[content_start..content_end]);
        }
        offset = end + 1;
    }
    None
}

/// Index of the `</div>` closing a div whose content starts at `content_start`.
fn matching_div_end(html: &str, content_start: usize) -> Option<usize> {
    let mut depth = 1usize;
    let mut offset = content_start;
    let bytes = html.as_bytes();
    while offset < bytes.len() {
        let rel = html[offset..].find('<')?;
        let pos = offset + rel;
        let tail = &html[pos..];
        if starts_ascii_ci(tail, "</div") && tag_boundary(html, pos + 5) {
            depth -= 1;
            if depth == 0 {
                return Some(pos);
            }
            offset = pos + 5;
        } else if starts_ascii_ci(tail, "<div") && tag_boundary(html, pos + 4) {
            depth += 1;
            offset = pos + 4;
        } else {
            offset = pos + 1;
        }
    }
    None
}

fn decode_entities(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(pos) = rest.find('&') {
        out.push_str(&rest[..pos]);
        let tail = &rest[pos..];
        let window_end = tail
            .char_indices()
            .take(16)
            .map(|(index, ch)| index + ch.len_utf8())
            .last()
            .unwrap_or(0);
        let Some(end) = tail[..window_end].find(';') else {
            out.push('&');
            rest = &tail[1..];
            continue;
        };
        let entity = &tail[1..end];
        let decoded = match entity {
            "amp" => Some('&'),
            "lt" => Some('<'),
            "gt" => Some('>'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            "nbsp" => Some(' '),
            "ndash" => Some('–'),
            "mdash" => Some('—'),
            "hellip" => Some('…'),
            _ if entity.starts_with("#x") || entity.starts_with("#X") => {
                u32::from_str_radix(&entity[2..], 16)
                    .ok()
                    .and_then(char::from_u32)
            }
            _ if entity.starts_with('#') => {
                entity[1..].parse::<u32>().ok().and_then(char::from_u32)
            }
            _ => None,
        };
        if let Some(ch) = decoded {
            out.push(ch);
        } else {
            out.push_str(&tail[..=end]);
        }
        rest = &tail[end + 1..];
    }
    out.push_str(rest);
    out
}

fn html_text(html: &str) -> String {
    let mut out = String::with_capacity(html.len());
    let mut rest = html;
    while let Some(pos) = rest.find('<') {
        out.push_str(&rest[..pos]);
        let after = &rest[pos..];
        if let Some(end) = tag_end(after, 0) {
            out.push(' ');
            rest = &after[end + 1..];
        } else {
            out.push('<');
            rest = &after[1..];
        }
    }
    out.push_str(rest);
    decode_entities(&out)
}

fn skip_raw_element(html: &str, start: usize, tag: &str) -> Option<usize> {
    let mut offset = start;
    while let Some(rel) = html[offset..].find("</") {
        let pos = offset + rel;
        let after = pos + 2;
        if starts_ascii_ci(&html[after..], tag) && tag_boundary(html, after + tag.len()) {
            return tag_end(html, after).map(|end| end + 1);
        }
        offset = after;
    }
    None
}

fn find_anchor_links(html: &str) -> Vec<String> {
    let mut links = Vec::new();
    let mut offset = 0;
    while let Some(rel) = html[offset..].find('<') {
        let start = offset + rel;
        let tail = &html[start..];
        if starts_ascii_ci(tail, "<script") && tag_boundary(html, start + 7) {
            match skip_raw_element(html, start, "script") {
                Some(next) => {
                    offset = next;
                    continue;
                }
                None => break,
            }
        }
        if starts_ascii_ci(tail, "<style") && tag_boundary(html, start + 6) {
            match skip_raw_element(html, start, "style") {
                Some(next) => {
                    offset = next;
                    continue;
                }
                None => break,
            }
        }
        if starts_ascii_ci(tail, "<a") && tag_boundary(html, start + 2) {
            let after = start + 2;
            if let Some(end) = tag_end(html, after) {
                let tag = &html[start..=end];
                if let Some(href) = attr_value(tag, "href") {
                    links.push(decode_entities(href));
                }
                offset = end + 1;
                continue;
            }
        }
        offset = start + 1;
    }
    links
}

/// Blogger serves tiny thumbnails by default; request a poster-sized variant.
pub fn upgrade_blogger_image(url: &str) -> String {
    if !url.contains("blogger.googleusercontent.com") && !url.contains("bp.blogspot.com") {
        return url.to_string();
    }
    // Path segments such as `/s320/`, `/s72-c/`, `/w72-h72-p-k-no-nu/`.
    let mut out = url.to_string();
    for (pattern, replacement) in [
        ("/s320/", "/s600/"),
        ("/s72-c/", "/s600/"),
        ("/w72-h72-p-k-no-nu/", "/s600/"),
        ("/s1600/", "/s600/"),
    ] {
        out = out.replace(pattern, replacement);
    }
    out
}

/// Build a card from the pieces a feed entry gives us.
pub fn card_from_feed_entry(
    title_raw: &str,
    url: &str,
    content_html: &str,
    _published: Option<&str>,
) -> MediaCard {
    let title_raw = title_raw.trim();
    // Some feed items carry the CMS's "Item: " prefix verbatim.
    let title_raw = title_raw.strip_prefix("Item: ").unwrap_or(title_raw);
    let (vn, en, year, episode) = split_title(title_raw);
    let display = vn
        .clone()
        .or_else(|| en.clone())
        .unwrap_or_else(|| title_raw.trim().to_string());
    let badges = badges_from(title_raw, episode.as_deref());
    let parsed = ParsedHtml::parse(content_html);
    let poster = parsed.poster();
    let synopsis = parsed
        .meta_block("noidung")
        .map(|text| synopsis_from_block(&text))
        .filter(|text| !text.is_empty());
    let genres = parsed
        .meta_block("theloai")
        .map(|text| genres_from_block(&text))
        .filter(|items| !items.is_empty());
    let status = parsed.meta_block("stt");
    let quality_source = format!("{} {}", title_raw, badges.join(" "));
    let extra = _published.map(|published| {
        vec![KeyValue {
            key: "published".to_string(),
            value: published.to_string(),
        }]
    });
    let authors = parsed
        .meta_block("tacgia")
        .map(|text| people_from_block(&text));
    let studio = parsed.meta_block("studio");
    let country = parsed.meta_block("quocgia");
    let release_year = year.or_else(|| year_from_url(url));
    let genre_links = genres
        .as_ref()
        .map(|items| genre_links(items.iter().cloned()))
        .filter(|links| !links.is_empty());

    MediaCard {
        id: path_id(url),
        url: url.to_string(),
        title: display,
        original_title: Some(title_raw.trim().to_string()),
        titles: titles_from_split(vn, en),
        poster: poster.clone(),
        backdrop: poster,
        synopsis,
        latest_episode: episode.clone(),
        badges,
        year: release_year,
        episode_count: episode.as_deref().and_then(episode_number),
        rating: None,
        rating_count: None,
        status: status.clone(),
        status_kind: status.as_deref().and_then(status_kind_from_label),
        content_rating: content_rating_from_text(title_raw),
        genres,
        authors: authors.clone(),
        studio: studio.clone(),
        country: country.clone(),
        is_featured: None,
        views: None,
        next_episode_air_info: None,
        quality_tag: quality_tag_from_text(&quality_source),
        seasons: None,
        extra,
        source_id: Some(crate::SOURCE_ID.to_string()),
        release_year: select_link("year", release_year.map(|y| y.to_string())),
        genre_links,
        author_links: authors
            .as_ref()
            .map(|items| select_links("author", items.iter().cloned()))
            .filter(|links| !links.is_empty()),
        studio_link: select_link("studio", studio),
        season_of: None,
        country_links: country
            .as_ref()
            .map(|value| select_links("country", std::iter::once(value.clone())))
            .filter(|links| !links.is_empty()),
        episodes: None,
    }
}

/// `https://www.asup.autos/2026/10/slug_6.html` → `2026/10/slug_6`
pub fn path_id(url: &str) -> String {
    let trimmed = url
        .trim_start_matches("https://")
        .trim_start_matches("http://");
    let tail = trimmed
        .find('/')
        .map(|i| &trimmed[i + 1..])
        .unwrap_or(trimmed);
    let tail = tail.split(['?', '#']).next().unwrap_or(tail);
    tail.trim_end_matches(".html").to_string()
}

pub fn year_from_url(url: &str) -> Option<u32> {
    let path = path_id(url);
    path.split('/').next()?.parse().ok()
}

/// Canonical absolute URL for a post path.
pub fn absolute_url(path: &str) -> String {
    if path.starts_with("http") {
        path.to_string()
    } else if path.starts_with('/') {
        format!("{BASE_URL}{path}")
    } else {
        format!("{BASE_URL}/{path}")
    }
}

/// Read one of the hidden `<div id="…">` metadata blocks the post template uses.
pub fn meta_block(html: &str, id: &str) -> Option<String> {
    ParsedHtml::parse(html).meta_block(id)
}

/// Synopsis, with the boilerplate keyword tail removed.
pub fn synopsis_from_block(text: &str) -> String {
    let noise = [
        "Anime Thuyết Minh, Hhtm, Anime VietSub",
        "Anime Thuyết Minh, Hhtm",
        "#Anime",
        "Animehaytv",
    ];
    let mut cleaned = text.replace("<br>", "\n").replace("<br/>", "\n");
    if let Some(cut) = noise.iter().filter_map(|marker| cleaned.find(marker)).min() {
        cleaned.truncate(cut);
    }
    collapse_whitespace(&cleaned)
}

/// Split `"Seinen, Fantasy, Hài hước."` into tags.
pub fn genres_from_block(text: &str) -> Vec<String> {
    text.split(',')
        .flat_map(|part| part.split('.'))
        .map(|part| part.trim().to_string())
        .filter(|part| !part.is_empty())
        .collect()
}

/// Normalize the source's free-form status label into a stable enum.
pub fn status_kind_from_label(label: &str) -> Option<AnimeStatus> {
    let lower = label.to_lowercase();
    if lower.trim().is_empty() {
        return None;
    }
    if lower.contains("hoàn thành") || lower.contains("hoan thanh") || lower.contains("full") {
        Some(AnimeStatus::Completed)
    } else if lower.contains("đang chiếu")
        || lower.contains("dang chieu")
        || lower.contains("ongoing")
    {
        Some(AnimeStatus::Ongoing)
    } else if lower.contains("tạm dừng") || lower.contains("tam dung") || lower.contains("hiatus")
    {
        Some(AnimeStatus::Hiatus)
    } else if lower.contains("hủy") || lower.contains("huy") || lower.contains("cancel") {
        Some(AnimeStatus::Cancelled)
    } else {
        Some(AnimeStatus::Unknown)
    }
}

/// Map age/publication hints to a normalized content rating.
pub fn content_rating_from_text(text: &str) -> Option<ContentRating> {
    let lower = text.to_lowercase();
    if lower.contains("18+") || lower.contains("nsfw") || lower.contains("hentai") {
        Some(ContentRating::Nsfw)
    } else if lower.contains("16+") || lower.contains("ecchi") || lower.contains("suggestive") {
        Some(ContentRating::Suggestive)
    } else if !lower.trim().is_empty() {
        Some(ContentRating::Safe)
    } else {
        None
    }
}

/// Parse air-time metadata such as `"24 phút"`, `"1h30"`, `"1 giờ 30 phút"`,
/// or `"01:24:00"` into seconds.
pub fn duration_seconds_from_text(text: &str) -> Option<i64> {
    let lower = text.to_lowercase();
    if let Some(hms) = parse_clock(&lower) {
        return Some(hms);
    }
    // Compact `1h30` / `1h30m` form.
    if let Some(pos) = lower.find('h') {
        let before = lower[..pos].trim();
        let after = lower[pos + 1..].trim();
        let hour_ok = !before.is_empty() && before.chars().all(|c| c.is_ascii_digit() || c == '.');
        let minute_part: String = after.chars().take_while(|c| c.is_ascii_digit()).collect();
        let after_is_minutes = after.is_empty()
            || after.starts_with(&minute_part) && minute_part.parse::<f64>().is_ok()
            || after.starts_with('m');
        if hour_ok && after_is_minutes {
            if let Ok(hours) = before.parse::<f64>() {
                let minutes = minute_part.parse::<f64>().unwrap_or(0.0);
                return Some((hours * 3600.0 + minutes * 60.0).round() as i64);
            }
        }
    }
    let mut total: f64 = 0.0;
    let mut found = false;
    let mut rest = lower.as_str();
    while let Some(start) = rest.find(|c: char| c.is_ascii_digit() || c == '.') {
        rest = &rest[start..];
        let end = rest
            .find(|c: char| !c.is_ascii_digit() && c != '.')
            .unwrap_or(rest.len());
        let Ok(number) = rest[..end].parse::<f64>() else {
            rest = &rest[end..];
            continue;
        };
        let after = &rest[end..];
        let trimmed = after.trim_start();
        let (seconds, unit_len) = if trimmed.starts_with("giờ") {
            (number * 3600.0, "giờ".len())
        } else if trimmed.starts_with("gio") {
            (number * 3600.0, "gio".len())
        } else if trimmed.starts_with("hour") {
            (number * 3600.0, "hour".len())
        } else if trimmed.starts_with("hr") {
            (number * 3600.0, "hr".len())
        } else if trimmed.starts_with("phút") {
            (number * 60.0, "phút".len())
        } else if trimmed.starts_with("phut") {
            (number * 60.0, "phut".len())
        } else if trimmed.starts_with("min") {
            (number * 60.0, "min".len())
        } else if trimmed.starts_with("giây") {
            (number, "giây".len())
        } else if trimmed.starts_with("giay") {
            (number, "giay".len())
        } else if trimmed.starts_with("sec") {
            (number, "sec".len())
        } else {
            return found.then_some(total.round() as i64);
        };
        total += seconds;
        found = true;
        let leading = after.len() - trimmed.len();
        rest = &rest[end + leading + unit_len..];
    }
    found.then_some(total.round() as i64)
}

fn parse_clock(text: &str) -> Option<i64> {
    let parts: Vec<&str> = text.trim().split(':').collect();
    if parts.len() < 2 || parts.len() > 3 {
        return None;
    }
    let numbers: Option<Vec<i64>> = parts
        .iter()
        .map(|part| part.trim().parse::<i64>().ok())
        .collect();
    let numbers = numbers?;
    if numbers.len() == 2 {
        Some(numbers[0] * 60 + numbers[1])
    } else {
        Some(numbers[0] * 3600 + numbers[1] * 60 + numbers[2])
    }
}

/// Split a comma-separated people list (`daodien`, `dienvien`, `tacgia`).
pub fn people_from_block(text: &str) -> Vec<String> {
    text.split(',')
        .flat_map(|part| part.split(';'))
        .map(|part| part.trim().to_string())
        .filter(|part| !part.is_empty() && !part.eq_ignore_ascii_case("n/a"))
        .collect()
}

/// Best-effort quality tag from title/badge text.
pub fn quality_tag_from_text(text: &str) -> Option<String> {
    let lower = text.to_lowercase();
    for (needle, label) in [
        ("4k", "4K"),
        ("2160p", "2160p"),
        ("fhd", "FHD"),
        ("1080p", "1080p"),
        ("720p", "720p"),
        ("hd", "HD"),
    ] {
        if lower.contains(needle) {
            return Some(label.to_string());
        }
    }
    None
}

pub fn collapse_whitespace(text: &str) -> String {
    text.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .trim()
        .to_string()
}

/// Extract post links from a search result page.
pub fn post_links_from_search(html: &str) -> Vec<String> {
    let mut seen: Vec<String> = Vec::new();
    for href in find_anchor_links(html) {
        if !href.contains(".html") {
            continue;
        }
        // Keep only post permalinks: /YYYY/MM/slug.html
        let id = path_id(&href);
        let mut parts = id.split('/');
        let year = parts.next().unwrap_or_default();
        let month = parts.next().unwrap_or_default();
        let slug = parts.next().unwrap_or_default();
        if year.len() == 4
            && year.chars().all(|c| c.is_ascii_digit())
            && month.len() == 2
            && !slug.is_empty()
            && !seen.contains(&id)
        {
            seen.push(id);
        }
    }
    seen.into_iter()
        .map(|id| format!("{BASE_URL}/{id}.html"))
        .collect()
}

/// Blogger labels whose feed scripts the post template loads for its related
/// carousel (`ul#movie-last-theater`). Returned in page order, de-duplicated,
/// without the leading slash or callback query.
pub fn related_labels_from_post(page: &str) -> Vec<String> {
    const NEEDLE: &str = "/feeds/posts/default/-/";
    let mut labels: Vec<String> = Vec::new();
    let mut rest = page;
    while let Some(pos) = rest.find(NEEDLE) {
        let start = pos + NEEDLE.len();
        let tail = &rest[start..];
        let end = tail
            .find(['?', '&', '\'', '"', '<', '>', '#', ' ', '\n', '\r'])
            .unwrap_or(tail.len());
        let label = tail[..end].trim().trim_end_matches('/');
        if !label.is_empty() && !labels.iter().any(|existing| existing == label) {
            labels.push(label.to_string());
        }
        rest = &tail[end..];
    }
    labels
}

fn is_generic_recommendation_label(label: &str) -> bool {
    matches!(
        label,
        "2026" | "anime" | "anime-moi" | "anime-seri" | "anime-hot" | "anime-sp" | "m4-2026"
    ) || label.starts_with("zz-")
}

/// Choose which related labels to fetch: genre/season labels first, then the
/// broad site labels as fallback. The site's script order starts with `2026`
/// and `anime`, and fetching those first would fill the row with the same
/// newest titles for every series.
pub fn prioritized_recommendation_labels(labels: &[String], max: usize) -> Vec<String> {
    let max = max.max(1);
    let mut out: Vec<String> = Vec::new();
    for label in labels {
        if out.len() >= max {
            break;
        }
        if is_generic_recommendation_label(label) || out.contains(label) {
            continue;
        }
        out.push(label.clone());
    }
    for label in labels {
        if out.len() >= max {
            break;
        }
        if !label.starts_with("zz-") && !out.contains(label) {
            out.push(label.clone());
        }
    }
    for fallback in ["anime-moi", "anime-seri", "2026"] {
        if out.len() >= max {
            break;
        }
        if !out.iter().any(|label| label == fallback) {
            out.push(fallback.to_string());
        }
    }
    out.truncate(max);
    out
}

/// Interleave cards from several label feeds so the first screen mixes
/// categories, dropping the current post and duplicates.
pub fn merge_recommendation_cards(
    batches: &[Vec<MediaCard>],
    current_id: &str,
    current_url: &str,
    limit: usize,
) -> Vec<MediaCard> {
    let mut out: Vec<MediaCard> = Vec::new();
    if limit == 0 {
        return out;
    }
    let current_path = path_id(current_url);
    let mut seen: Vec<String> = Vec::new();
    if !current_id.is_empty() {
        seen.push(current_id.to_string());
    }
    if !current_path.is_empty() {
        seen.push(current_path.clone());
    }
    let longest = batches.iter().map(Vec::len).max().unwrap_or(0);
    for index in 0..longest {
        for batch in batches {
            let Some(card) = batch.get(index) else {
                continue;
            };
            if out.len() >= limit {
                return out;
            }
            let card_path = path_id(&card.url);
            if card.id == current_id
                || card.url == current_url
                || (!current_path.is_empty() && card_path == current_path)
            {
                continue;
            }
            let key = if !card_path.is_empty() {
                card_path
            } else if !card.id.is_empty() {
                card.id.clone()
            } else {
                card.title.to_lowercase()
            };
            if seen.contains(&key) {
                continue;
            }
            seen.push(key);
            out.push(card.clone());
        }
    }
    out
}

pub fn parse_error(message: impl Into<String>) -> PluginError {
    PluginError::Parse(message.into())
}

/// Result wrapper so callers get one error type for a missing blob.
pub fn require_blob(html: &str) -> Result<&str> {
    crate::blob::extract_payload(html)
        .ok_or_else(|| parse_error("post has no [id]…[/id] episode block"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_vietnamese_and_japanese_titles() {
        let raw = "Chuyển sinh thành goblin đấy, có sao không -- Season 1 - Tensei goblin \
dakedo shitsumon aru - So what s wrong with getting reborn as a goblin (2026) [Tập 06 Thuyết Minh]";
        let (vn, en, year, episode) = split_title(raw);
        assert_eq!(
            vn.as_deref(),
            Some("Chuyển sinh thành goblin đấy, có sao không")
        );
        assert_eq!(year, Some(2026));
        assert_eq!(episode.as_deref(), Some("Tập 06 Thuyết Minh"));
        let en = en.unwrap();
        assert!(en.starts_with("Season 1 - Tensei goblin"), "got {en}");
        assert!(!en.contains("2026"));
        assert!(!en.contains('['));
    }

    #[test]
    fn episode_number_reads_after_tap() {
        assert_eq!(episode_number("Tập 06 Thuyết Minh"), Some(6));
        assert_eq!(episode_number("Tập 12"), Some(12));
        assert_eq!(episode_number("Thuyết Minh"), None);
    }

    #[test]
    fn badges_detect_dub_and_sub() {
        let badges = badges_from(
            "Film -- Name (2026) [Tập 04 Thuyết Minh]",
            Some("Tập 04 Thuyết Minh"),
        );
        assert_eq!(badges, vec!["Thuyết Minh".to_string()]);
    }

    #[test]
    fn path_id_strips_host_and_extension() {
        assert_eq!(
            path_id("https://www.asup.autos/2026/10/slug_6.html?m=1"),
            "2026/10/slug_6"
        );
        assert_eq!(
            year_from_url("https://www.asup.autos/2026/10/slug_6.html"),
            Some(2026)
        );
    }

    #[test]
    fn upgrades_thumbnail_sizes() {
        let url = "https://blogger.googleusercontent.com/img/b/abc/s320/poster.jpg";
        assert!(upgrade_blogger_image(url).contains("/s600/"));
        assert_eq!(
            upgrade_blogger_image("https://cdn.example.com/a.jpg"),
            "https://cdn.example.com/a.jpg"
        );
    }

    #[test]
    fn reads_metadata_blocks_and_drops_placeholders() {
        let html = r#"<div id="theloai"> Seinen, Fantasy. </div><div id="time">???</div>"#;
        assert_eq!(
            meta_block(html, "theloai").as_deref(),
            Some("Seinen, Fantasy.")
        );
        assert_eq!(meta_block(html, "time"), None);
        assert_eq!(
            genres_from_block("Seinen, Fantasy, Hài hước, Phiêu lưu."),
            vec!["Seinen", "Fantasy", "Hài hước", "Phiêu lưu"]
        );
    }

    #[test]
    fn synopsis_truncates_keyword_tail() {
        let text =
            "-- Akira là nhân viên văn phòng. Anime Thuyết Minh, Hhtm, Anime VietSub, Hoạt Hình";
        let out = synopsis_from_block(text);
        assert_eq!(out, "-- Akira là nhân viên văn phòng.");
    }

    #[test]
    fn related_labels_follow_template_scripts() {
        let html = r#"
            <script src='/feeds/posts/default/-/2026?alt=json-in-script&callback=bay_lq&max-results=16'></script>
            <script src='/feeds/posts/default/-/fantasy?alt=json-in-script&callback=bay_lq&max-results=16'></script>
            <script src='/feeds/posts/default/-/fantasy?alt=json-in-script'></script>
            <script src='/feeds/posts/default/-/zz-all-goblin?alt=json-in-script'></script>
        "#;
        assert_eq!(
            related_labels_from_post(html),
            vec![
                "2026".to_string(),
                "fantasy".to_string(),
                "zz-all-goblin".to_string()
            ]
        );
    }

    #[test]
    fn recommendation_labels_skip_broad_labels_first() {
        let labels: Vec<String> = [
            "2026",
            "anime",
            "anime-moi",
            "anime-seri",
            "fantasy",
            "hai-huoc",
            "hoat-hinh",
            "m4-2026",
            "zz-all-goblin",
        ]
        .into_iter()
        .map(str::to_string)
        .collect();
        assert_eq!(
            prioritized_recommendation_labels(&labels, 4),
            vec!["fantasy", "hai-huoc", "hoat-hinh", "2026"]
        );
        assert_eq!(
            prioritized_recommendation_labels(&[], 2),
            vec!["anime-moi", "anime-seri"]
        );
    }

    fn card(id: &str, title: &str) -> MediaCard {
        MediaCard {
            id: id.to_string(),
            url: format!("https://www.asup.autos/{id}.html"),
            title: title.to_string(),
            original_title: None,
            titles: Vec::new(),
            poster: None,
            backdrop: None,
            synopsis: None,
            latest_episode: None,
            badges: Vec::new(),
            year: None,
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
            extra: None,
            source_id: None,
            release_year: None,
            genre_links: None,
            author_links: None,
            studio_link: None,
            season_of: None,
            country_links: None,
            episodes: None,
        }
    }

    #[test]
    fn recommendations_interleave_dedupe_and_exclude_current() {
        let batches = vec![
            vec![card("2026/10/a", "A"), card("2026/10/dup", "Dup")],
            vec![
                card("2026/10/dup", "Dup 2"),
                card("2026/10/b", "B"),
                card("2026/10/c", "C"),
            ],
        ];
        let out = merge_recommendation_cards(
            &batches,
            "2026/10/b",
            "https://www.asup.autos/2026/10/b.html",
            3,
        );
        let titles: Vec<&str> = out.iter().map(|c| c.title.as_str()).collect();
        assert_eq!(titles, vec!["A", "Dup 2", "C"]);
    }

    #[test]
    fn feed_cards_drop_item_prefix() {
        let card = card_from_feed_entry(
            "Item: Những cô gái -- Season 1 (2026) [Tập 02 Thuyết Minh]",
            "https://www.asup.autos/2026/10/x.html",
            r#"<img src="https://blogger.googleusercontent.com/img/a/s320/x.jpg">"#,
            None,
        );
        assert_eq!(card.title, "Những cô gái");
        assert_eq!(card.id, "2026/10/x");
    }

    #[test]
    fn search_links_keep_only_permalinks() {
        let html = r#"
            <a href="https://www.asup.autos/2026/10/chuyen-sinh_6.html">a</a>
            <a href="/search/label/anime">b</a>
            <a href="https://www.asup.autos/2026/10/chuyen-sinh_6.html">dup</a>
            <a href="https://www.asup.autos/feeds/posts/default">c</a>
        "#;
        let links = post_links_from_search(html);
        assert_eq!(
            links,
            vec!["https://www.asup.autos/2026/10/chuyen-sinh_6.html"]
        );
    }

    #[test]
    fn metadata_helpers_normalize_status_rating_duration_and_people() {
        assert_eq!(
            status_kind_from_label("Đang chiếu"),
            Some(AnimeStatus::Ongoing)
        );
        assert_eq!(
            status_kind_from_label("Hoàn thành"),
            Some(AnimeStatus::Completed)
        );
        assert_eq!(
            status_kind_from_label("Tạm dừng"),
            Some(AnimeStatus::Hiatus)
        );
        assert_eq!(status_kind_from_label("Hủy"), Some(AnimeStatus::Cancelled));
        assert_eq!(status_kind_from_label("???"), Some(AnimeStatus::Unknown));
        assert_eq!(status_kind_from_label("  "), None);

        assert_eq!(
            content_rating_from_text("18+ NSFW"),
            Some(ContentRating::Nsfw)
        );
        assert_eq!(
            content_rating_from_text("16+ ecchi"),
            Some(ContentRating::Suggestive)
        );
        assert_eq!(
            content_rating_from_text("Goblin Slayer"),
            Some(ContentRating::Safe)
        );

        assert_eq!(duration_seconds_from_text("24 phút"), Some(24 * 60));
        assert_eq!(duration_seconds_from_text("1h30"), Some(90 * 60));
        assert_eq!(duration_seconds_from_text("1 giờ 30 phút"), Some(90 * 60));
        assert_eq!(duration_seconds_from_text("01:24:00"), Some(84 * 60));
        assert_eq!(duration_seconds_from_text("???"), None);

        assert_eq!(
            people_from_block("Tác giả A, Tác giả B; N/A"),
            vec!["Tác giả A", "Tác giả B"]
        );
        assert_eq!(
            quality_tag_from_text("1080p Vietsub"),
            Some("1080p".to_string())
        );
        assert_eq!(quality_tag_from_text("No hint"), None);
    }

    #[test]
    fn feed_card_reads_rich_metadata_blocks() {
        let content = r#"
            <img src="https://blogger.googleusercontent.com/img/a/s320/x.jpg">
            <div id="theloai">Seinen, Fantasy.</div>
            <div id="noidung">Một câu chuyện. Anime Thuyết Minh, Hhtm</div>
            <div id="stt">Hoàn thành</div>
            <div id="quocgia">Nhật bản</div>
            <div id="tacgia">Tác giả A, Tác giả B</div>
            <div id="studio">Studio X</div>
        "#;
        let card = card_from_feed_entry(
            "Goblin -- Goblin Slayer (2026) [Tập 06 Thuyết Minh 1080p]",
            "https://www.asup.autos/2026/10/goblin.html",
            content,
            Some("2026-10-01T00:00:00Z"),
        );
        assert_eq!(
            card.original_title.as_deref(),
            Some("Goblin -- Goblin Slayer (2026) [Tập 06 Thuyết Minh 1080p]")
        );
        assert_eq!(
            card.genres.as_deref(),
            Some(&["Seinen".to_string(), "Fantasy".to_string()][..])
        );
        assert_eq!(card.synopsis.as_deref(), Some("Một câu chuyện."));
        assert_eq!(card.status.as_deref(), Some("Hoàn thành"));
        assert_eq!(card.status_kind, Some(AnimeStatus::Completed));
        assert_eq!(card.country.as_deref(), Some("Nhật bản"));
        assert_eq!(
            card.authors.as_deref(),
            Some(&["Tác giả A".to_string(), "Tác giả B".to_string()][..])
        );
        assert_eq!(card.studio.as_deref(), Some("Studio X"));
        assert_eq!(card.quality_tag.as_deref(), Some("1080p"));
        assert_eq!(card.episode_count, Some(6));
        assert_eq!(card.source_id.as_deref(), Some("asup"));
        let release_year = card.release_year.as_ref().expect("release year link");
        assert_eq!(release_year.name, "2026");
        assert_eq!(
            release_year.filters,
            vec![api::FilterValue::Select {
                id: "year".into(),
                value: "2026".into(),
            }]
        );
        assert_eq!(
            card.genre_links.as_ref().unwrap()[0].filters,
            vec![api::FilterValue::MultiSelect {
                id: "genre".into(),
                included: vec!["Seinen".into()],
                excluded: Vec::new(),
            }]
        );
        assert_eq!(
            card.genre_links
                .as_ref()
                .unwrap()
                .iter()
                .map(|link| link.name.as_str())
                .collect::<Vec<_>>(),
            vec!["Seinen", "Fantasy"]
        );
        assert_eq!(
            card.author_links
                .as_ref()
                .unwrap()
                .iter()
                .map(|link| link.name.as_str())
                .collect::<Vec<_>>(),
            vec!["Tác giả A", "Tác giả B"]
        );
        assert_eq!(
            card.studio_link.as_ref().map(|link| link.name.as_str()),
            Some("Studio X")
        );
        assert_eq!(
            card.country_links
                .as_ref()
                .unwrap()
                .iter()
                .map(|link| link.name.as_str())
                .collect::<Vec<_>>(),
            vec!["Nhật bản"]
        );
        let published = card
            .extra
            .as_ref()
            .and_then(|pairs| pairs.iter().find(|pair| pair.key == "published"))
            .map(|pair| pair.value.as_str());
        assert_eq!(published, Some("2026-10-01T00:00:00Z"));
    }
}
