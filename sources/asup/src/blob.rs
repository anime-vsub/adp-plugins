//! Parser for the episode payload the source embeds inside `[id] … [/id]`.
//!
//! The payload is not JSON. It is a `|`-separated list of segments where a
//! segment is either a group header, an episode slot, or a group terminator:
//!
//! ```text
//! Demo;|
//! {TX OFF}|
//! {TT Thuyết Minh}(TS Ani-One)|
//! 01;https://www.youtube.com/watch?v=ID;;a00:00.150=https://…/01.m4a,m
//! |02;https://www.youtube.com/watch?v=ID;06:10-06:48;a=https://…/02.m4a,m
//! |04;https://www.youtube.com/watch?v=ID;kc1r8wtn0aynfsqahi4fx131lx15f;a=https://…
//! |(/TS Ani-One){/TT Thuyết Minh}|
//! ```
//!
//! Episode fields, matching the site's own `d_spk(index, field)` accessor:
//!
//! | # | meaning |
//! |---|---------|
//! | 0 | label (`01`, `Trailer 1`, …) |
//! | 1 | primary stream link |
//! | 2 | speed windows, or an opaque token we deliberately ignore |
//! | 3 | dub audio field, `a<offset>=<url>[,m]` |
//! | 4 | alternative "ram" audio url, `ad=<url>` |
//!
//! Real payloads are dirty (`a00:05=hhttps://…`, `ahttps://…`, duplicated
//! indices, trailing `,m`), so every field is parsed defensively.

use api::{DubTrack, Episode, PlaybackHint, ServerGroup, SpeedSegment, StreamKind, StreamSource};

/// Rate the source applies to a speed window that does not declare its own.
pub const DEFAULT_SPEED_SEGMENT_RATE: f32 = 1.1;

/// Name shown for episodes that appear before the first labelled group.
const UNNAMED_GROUP: &str = "Mặc định";

#[derive(Debug, Clone, PartialEq)]
pub struct ParsedEpisodeBlob {
    pub groups: Vec<ServerGroup>,
}

impl ParsedEpisodeBlob {
    pub fn playable_count(&self) -> u32 {
        let mut seen = std::collections::BTreeSet::new();
        for group in &self.groups {
            for episode in &group.episodes {
                if !episode.sources.is_empty() {
                    seen.insert(episode.index);
                }
            }
        }
        seen.len() as u32
    }

    /// Number of distinct episode numbers reported (including placeholders).
    pub fn total_count(&self) -> u32 {
        let mut seen = std::collections::BTreeSet::new();
        for group in &self.groups {
            for episode in &group.episodes {
                seen.insert(episode.index);
            }
        }
        seen.len() as u32
    }
}

/// Extract the raw payload between `[id]` and `[/id]`.
pub fn extract_payload(html: &str) -> Option<&str> {
    let start = html.find("[id]")? + "[id]".len();
    let rest = &html[start..];
    let end = rest.find("[/id]")?;
    Some(&rest[..end])
}

pub fn parse(html: &str) -> Option<ParsedEpisodeBlob> {
    let payload = extract_payload(html)?;
    Some(parse_payload(payload))
}

pub fn parse_payload(payload: &str) -> ParsedEpisodeBlob {
    let mut groups: Vec<ServerGroup> = Vec::new();
    // Segments emitted before any group header still belong to *something*.
    let mut implicit: Option<ServerGroup> = None;
    let mut current: Option<ServerGroup> = None;

    for raw_segment in payload.split('|') {
        let segment = raw_segment.trim();
        if segment.is_empty() {
            continue;
        }

        if let Some((label, provider)) = parse_group_header(segment) {
            if let Some(done) = current.take() {
                groups.push(done);
            } else if let Some(done) = implicit.take() {
                groups.push(done);
            }
            current = Some(ServerGroup {
                key: Some(label.clone()),
                is_dub: Some(is_dub_label(&label)),
                label,
                provider,
                quality: None,
                language: None,
                sort_index: Some(groups.len() as u32),
                episodes: Vec::new(),
            });
            continue;
        }

        if is_group_terminator(segment) {
            if let Some(done) = current.take() {
                if !done.episodes.is_empty() {
                    groups.push(done);
                }
            }
            continue;
        }

        if let Some(episode) = parse_episode(segment) {
            let container = match current.as_mut() {
                Some(group) => group,
                None => implicit.get_or_insert_with(|| ServerGroup {
                    key: Some(UNNAMED_GROUP.to_string()),
                    label: UNNAMED_GROUP.to_string(),
                    provider: None,
                    quality: None,
                    language: None,
                    is_dub: None,
                    sort_index: None,
                    episodes: Vec::new(),
                }),
            };
            container.episodes.push(episode);
        }
    }

    if let Some(done) = current.take() {
        groups.push(done);
    }
    if let Some(done) = implicit.take() {
        if groups.is_empty() {
            groups.push(done);
        } else {
            // Merge the prefix episodes into the first real group.
            let mut merged = done.episodes;
            merged.append(&mut groups[0].episodes);
            groups[0].episodes = merged;
        }
    }

    // Drop groups that carry no episode at all (empty `{TT …}` blocks).
    groups.retain(|group| !group.episodes.is_empty());
    ParsedEpisodeBlob { groups }
}

/// `{TT Thuyết Minh}(TS Ani-One)` → label + provider.
fn parse_group_header(segment: &str) -> Option<(String, Option<String>)> {
    if !segment.starts_with("{TT") {
        return None;
    }
    let label_start = segment.find("TT").map(|i| i + 2)?;
    let label_end = segment[label_start..].find('}').map(|i| label_start + i)?;
    let label = segment[label_start..label_end].trim();
    if label.is_empty() {
        return None;
    }

    let provider = segment[label_end..]
        .find("(TS ")
        .and_then(|rel| {
            let start = label_end + rel + 4;
            segment[start..]
                .find(')')
                .map(|end| &segment[start..start + end])
        })
        .map(|p| p.trim().to_string())
        .filter(|p| !p.is_empty());

    Some((label.to_string(), provider))
}

fn is_group_terminator(segment: &str) -> bool {
    segment.starts_with("(/TS") || segment.starts_with("{/TT")
}

fn parse_episode(segment: &str) -> Option<Episode> {
    let mut fields = segment.split(';');
    let label = fields.next()?.trim();
    // A group header never reaches here, but a stray `Demo` marker would.
    if label.is_empty() || label.contains('{') {
        return None;
    }

    let index = episode_index(label)?;
    let mut source = StreamSource {
        kind: StreamKind::Embed,
        url: String::new(),
        name: Some("Embed".to_string()),
        quality: None,
        language: None,
        video_id: None,
        referer: None,
        user_agent: None,
        headers: Vec::new(),
        is_content: Some(false),
        subtitles: None,
        intro: None,
        outro: None,
        dub: None,
        dub_fallback_url: None,
        hint: PlaybackHint::default(),
    };

    // Field 1: primary stream link.
    if let Some(link) = fields.next().map(str::trim).filter(|f| !f.is_empty()) {
        apply_primary_link(&mut source, link);
    }

    // Field 2: speed windows (or an opaque token we ignore on purpose).
    if let Some(field) = fields.next().map(str::trim) {
        source.hint = parse_speed_field(field);
    }

    // Field 3: dub audio.
    if let Some(field) = fields.next().map(str::trim) {
        source.dub = parse_audio_field(field);
    }

    // Field 4 (and any later): alternate "ram" audio link.
    for field in fields {
        if let Some(url) = parse_ram_audio_field(field) {
            source.dub_fallback_url = Some(url);
            break;
        }
    }

    let has_stream = !source.url.is_empty() || source.dub.is_some();
    if !has_stream {
        return None;
    }

    Some(Episode {
        key: Some(label.to_string()),
        index,
        label: label.to_string(),
        episode_number: Some(label.to_string()),
        title: None,
        thumbnail: None,
        quality: None,
        duration_seconds: None,
        url: None,
        language: None,
        date_uploaded_ms: None,
        locked: Some(false),
        sources: vec![source],
    })
}

fn is_dub_label(label: &str) -> bool {
    let lower = label.to_lowercase();
    lower.contains("thuyết minh")
        || lower.contains("thuyet minh")
        || lower.contains("lồng tiếng")
        || lower.contains("long tieng")
        || lower.contains("dub")
}

/// `01`, `1`, `Trailer 1`, `11 (2)` → ordinal. Non-numeric labels are ordered
/// after numbered episodes so they never displace them.
fn episode_index(label: &str) -> Option<u32> {
    let digits: String = label.chars().take_while(|c| c.is_ascii_digit()).collect();
    if let Ok(n) = digits.parse::<u32>() {
        return Some(n);
    }
    if label.to_ascii_lowercase().starts_with("trailer") {
        let tail: String = label
            .chars()
            .skip_while(|c| !c.is_ascii_digit())
            .take_while(|c| c.is_ascii_digit())
            .collect();
        // Park trailers after real episodes of the same group.
        return Some(90_000 + tail.parse::<u32>().unwrap_or(0));
    }
    None
}

fn apply_primary_link(source: &mut StreamSource, link: &str) {
    let link = strip_video_volume(link);
    if link.is_empty() {
        return;
    }
    if let Some(id) = youtube_id(link) {
        source.kind = StreamKind::Youtube;
        source.name = Some("YouTube".to_string());
        source.url = format!("https://www.youtube.com/watch?v={id}");
        source.video_id = Some(id);
        source.referer = Some("https://www.youtube.com/".into());
        return;
    }
    if let Some(url) = normalize_direct_url(link) {
        source.kind = StreamKind::Direct;
        source.name = Some("Direct".to_string());
        source.url = url;
        return;
    }
    source.kind = StreamKind::Embed;
    source.name = Some("Embed".to_string());
    source.url = link.to_string();
}

/// `…?v=ID#sub=x`, `…watch?v=ID?si=…` and `youtu.be/ID` all yield `ID`.
pub fn youtube_id(text: &str) -> Option<String> {
    // Only fragment/param separators are cut: YouTube share links append `?si=`
    // *after* the id, so cutting on `?` would eat the id itself.
    let cut = text.split(['#', '&']).next().unwrap_or(text).trim();

    let after = |marker: &str| -> Option<String> {
        let start = cut.find(marker)? + marker.len();
        let id: String = cut[start..]
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
            .collect();
        (id.len() == 11).then_some(id)
    };

    if cut.contains("youtu.be/") {
        return after("youtu.be/");
    }
    if cut.contains("youtube") {
        if let Some(id) = after("/embed/") {
            return Some(id);
        }
        if let Some(id) = after("watch?v=") {
            return Some(id);
        }
        if let Some(id) = after("/v/") {
            return Some(id);
        }
    }
    None
}

/// The source sometimes glues stray characters (`hhttps://…`, `https://…` missing
/// its scheme) in front of archive URLs. Recover the URL instead of failing.
fn normalize_direct_url(link: &str) -> Option<String> {
    let cleaned = link.trim();
    if cleaned.is_empty() {
        return None;
    }

    let scheme_at = cleaned
        .find("https://")
        .map(|pos| (pos, "https://"))
        .or_else(|| cleaned.find("http://").map(|pos| (pos, "http://")));

    if let Some((pos, scheme)) = scheme_at {
        let rest = &cleaned[pos + scheme.len()..];
        if rest.contains('.') && rest.len() > 6 {
            return Some(format!("https://{rest}"));
        }
        return None;
    }

    if let Some(rest) = cleaned.strip_prefix("//") {
        if rest.contains('.') && rest.len() > 6 {
            return Some(format!("https://{rest}"));
        }
    }

    None
}

/// `,m` / `,72` suffix the site strips before playing.
fn strip_video_volume(link: &str) -> &str {
    if let Some(pos) = link.rfind(',') {
        let tail = &link[pos + 1..];
        if !tail.is_empty() && tail.chars().all(|c| c.is_ascii_digit()) {
            return &link[..pos];
        }
    }
    link
}

/// `a<offset>=<url>[,m]` → dub track. `<offset>` accepts `hh:mm`, `mm:ss.mmm`,
/// a signed value, and the malformed `h` some posts glue onto the URL.
pub fn parse_audio_field(field: &str) -> Option<DubTrack> {
    let field = field.trim();
    if !field.starts_with('a') {
        return None;
    }

    // Dirty rows look like `ahttps://…` (no `=`), so fall back to treating the
    // whole tail as a URL with a zero offset.
    let (offset_text, rest) = match field[1..].find('=') {
        Some(rel) => (&field[1..1 + rel], &field[2 + rel..]),
        None => ("", &field[1..]),
    };

    let (url, mode) = match rest.rfind(',') {
        Some(pos) if rest[pos + 1..].trim() == "m" => (&rest[..pos], "m"),
        Some(_) => (rest, "both"),
        None => (rest, "both"),
    };

    let url = normalize_direct_url(url)?;
    Some(DubTrack {
        url,
        offset_ms: offset_ms(offset_text),
        mime: None,
        mute_video: mode == "m",
    })
}

/// `ad=<url>` → alternate audio url.
pub fn parse_ram_audio_field(field: &str) -> Option<String> {
    let field = field.trim();
    let url = field.strip_prefix("ad=")?;
    normalize_direct_url(url)
}

/// `00:00.150`, `00:05`, `-00:01.200` → milliseconds.
pub fn offset_ms(text: &str) -> i64 {
    let text = text.trim();
    if text.is_empty() {
        return 0;
    }
    let (sign, text) = match text.strip_prefix('-') {
        Some(rest) => (-1_i64, rest),
        None => (1_i64, text),
    };
    let value = time_to_seconds(text);
    (sign as f64 * value * 1000.0).round() as i64
}

fn time_to_seconds(text: &str) -> f64 {
    let mut total = 0.0;
    let parts: Vec<&str> = text.split(':').collect();
    let n = parts.len();
    for (i, part) in parts.iter().enumerate() {
        let value = part.trim().parse::<f64>().unwrap_or(0.0);
        let power = n.saturating_sub(i + 1) as i32;
        total += value * 60_f64.powi(power);
    }
    total
}

/// `06:10-06:48,12:23-12:48,-1.2` → speed windows.
///
/// The site's format is `start-end[-rate]` with a length-encoded rate where
/// `12` means `1.2`. Opaque tokens (the `yb…`/`kc1r…` style values) produce an
/// empty list: the source states they are an internal copyright encoding we are
/// not meant to reverse.
pub fn parse_speed_field(field: &str) -> PlaybackHint {
    let mut hint = PlaybackHint::default();
    let field = field.trim();
    if field.is_empty() {
        return hint;
    }

    for raw in field.split(',') {
        let raw = raw.trim();
        if raw.is_empty() {
            continue;
        }
        let mut parts = raw.split('-');
        let Some(start) = parts.next() else { continue };
        let Some(end) = parts.next() else { continue };
        let rate = parts
            .next()
            .map(parse_rate)
            .unwrap_or(DEFAULT_SPEED_SEGMENT_RATE);

        let start_ms = compact_time_ms(start);
        let end_ms = compact_time_ms(end);
        let (Some(start_ms), Some(end_ms)) = (start_ms, end_ms) else {
            continue;
        };
        if end_ms <= start_ms {
            continue;
        }
        hint.speed_segments.push(SpeedSegment {
            start_ms,
            end_ms,
            rate,
        });
    }

    hint.speed_segments.sort_by_key(|s| s.start_ms);
    hint
}

/// `12` → `1.2`, `1.2` → `1.2`, `150` → `1.50`.
fn parse_rate(text: &str) -> f32 {
    let text = text.trim();
    if text.contains('.') || text.contains(',') {
        return text.replace(',', ".").parse().unwrap_or(1.0);
    }
    match text.parse::<f32>() {
        Ok(v) if (1.0..=3.0).contains(&v) => v,
        Ok(v) if (10.0..100.0).contains(&v) => v / 10.0,
        Ok(v) if (100.0..1000.0).contains(&v) => v / 100.0,
        _ => 1.0,
    }
}

/// `0610` → 370_000 ms (mm:ss). Also accepts `06:10`.
fn compact_time_ms(text: &str) -> Option<u64> {
    let text = text.trim();
    if text.is_empty() {
        return None;
    }
    if text.contains(':') {
        return Some((time_to_seconds(text) * 1000.0).round() as u64);
    }
    let digits = text.replace(|c: char| !c.is_ascii_digit(), "");
    match digits.len() {
        // mmss
        3 | 4 => {
            let minutes = &digits[..digits.len() - 2];
            let seconds = &digits[digits.len() - 2..];
            let m: u64 = minutes.parse().ok()?;
            let s: u64 = seconds.parse().ok()?;
            Some((m * 60 + s) * 1000)
        }
        // two-digit minute value plus seconds, e.g. `1231` handled above
        _ => digits.parse::<u64>().ok().map(|v| v * 1000),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const REAL_BLOB: &str = "\n\nDemo;|\n{TX OFF}|\n{TT Thuyết Minh}(TS Ani-One)|\n\
01;https://www.youtube.com/watch?v=P2hfW_eHh7A;;a00:00.150=https://archive.org/download/goblin-dakedo-shitsumon-s-1-01/Goblin%20dakedo%20shitsumon%20s1%2001.m4a,m\n\
|02;https://www.youtube.com/watch?v=MbH6DWD_9y8;06:10-06:48,12:23-12:48;a=https://archive.org/download/goblin-dakedo-shitsumon-s-1-02/Goblin%20dakedo%20shitsumon%20s1%2002.m4a,m\n\
|03;https://www.youtube.com/watch?v=Vrnc1capeWM;04:39-05:39,12:31-13:15;a=https://archive.org/download/goblin-dakedo-shitsumon-s-1-03/Goblin%20dakedo%20shitsumon%20s1%2003.m4a,m\n\
|04;https://www.youtube.com/watch?v=T7dwNBYyOic;05:18-06:07,14:40-15:37;a=https://ia601608.us.archive.org/11/items/goblin-dakedo-shitsumon-s-1-04/Goblin%20dakedo%20shitsumon%20s1%2004.m4a,m\n\
|05;https://www.youtube.com/watch?v=Bn1-6Lpik9o;04:14-05:02,09:42-10:18,13:30-14:25;ahttps://dn711000.ca.archive.org/0/items/goblin-dakedo-shitsumon-s-1-05/Goblin%20dakedo%20shitsumon%20s1%2005.m4a,m\n\
|06;https://www.youtube.com/watch?v=O1UQdBmD1SY;yb627ctonyd4o8skiyeqmm54wmnoq;a=https://dn710406.ca.archive.org/0/items/goblin-dakedo-shitsumon-s-1-06/Goblin%20dakedo%20shitsumon%20s1%2006.m4a,m\n\
|07;\n|08;\n|09;\n|10;\n|11;\n|12;\n|11;\n|\n(/TS Ani-One){/TT Thuyết Minh}|\n\
01;\n|02;\n|03;\n|04;\n|05;\n|06;\n|07;\n|08;\n|09;\n|10;\n|11;\n|12;\n|13;\n|14;\n|15;\n|16;\n|17;\n|18;\n|19;\n|20;\n|21;\n|22;\n|23;\n|24;\n|\n\n";

    fn goblin() -> ParsedEpisodeBlob {
        parse_payload(REAL_BLOB)
    }

    #[test]
    fn keeps_only_groups_that_have_episodes() {
        let blob = goblin();
        assert_eq!(
            blob.groups.len(),
            1,
            "the trailing empty group must be dropped"
        );
        let group = &blob.groups[0];
        assert_eq!(group.label, "Thuyết Minh");
        assert_eq!(group.provider.as_deref(), Some("Ani-One"));
        assert_eq!(group.display_name(), "Thuyết Minh · Ani-One");
    }

    #[test]
    fn empty_episode_slots_are_skipped() {
        let group = &goblin().groups[0];
        // Slots 07..12 are declared but have no stream, and 11 appears twice.
        assert_eq!(group.episodes.len(), 6);
        assert_eq!(
            group.episodes.iter().map(|e| e.index).collect::<Vec<_>>(),
            vec![1, 2, 3, 4, 5, 6]
        );
    }

    #[test]
    fn youtube_episodes_expose_video_ids() {
        let first = &goblin().groups[0].episodes[0];
        let source = &first.sources[0];
        assert_eq!(source.kind, StreamKind::Youtube);
        assert_eq!(source.video_id.as_deref(), Some("P2hfW_eHh7A"));
        assert_eq!(source.url, "https://www.youtube.com/watch?v=P2hfW_eHh7A");
    }

    #[test]
    fn dub_track_carries_offset_and_mute_hint() {
        let ep1 = &goblin().groups[0].episodes[0];
        let dub = ep1.sources[0]
            .dub
            .as_ref()
            .expect("episode 1 has dub audio");
        assert_eq!(dub.offset_ms, 150);
        assert!(dub.mute_video);
        assert!(dub.url.starts_with("https://archive.org/download/"));
        assert!(
            !dub.url.ends_with(','),
            "trailing ,m must not leak into the url"
        );
    }

    #[test]
    fn malformed_audio_field_without_equals_is_recovered() {
        // Episode 05 has `ahttps://…` — no `=` separator at all.
        let ep5 = &goblin().groups[0].episodes[4];
        let dub = ep5.sources[0]
            .dub
            .as_ref()
            .expect("episode 5 has dub audio");
        assert_eq!(dub.offset_ms, 0);
        assert_eq!(
            dub.url,
            "https://dn711000.ca.archive.org/0/items/goblin-dakedo-shitsumon-s-1-05/Goblin%20dakedo%20shitsumon%20s1%2005.m4a"
        );
    }

    #[test]
    fn speed_windows_parse_into_hint() {
        let ep2 = &goblin().groups[0].episodes[1];
        let hint = &ep2.sources[0].hint;
        assert_eq!(hint.speed_segments.len(), 2);
        assert_eq!(hint.speed_segments[0].start_ms, 6 * 60_000 + 10_000);
        assert_eq!(hint.speed_segments[0].end_ms, 6 * 60_000 + 48_000);
        assert!((hint.speed_segments[0].rate - 1.1).abs() < f32::EPSILON);
        assert_eq!(hint.rate_at(6 * 60_000 + 20_000), 1.1);
        assert_eq!(hint.rate_at(60_000), 1.0);
    }

    #[test]
    fn explicit_rate_suffix_is_honoured() {
        let hint = parse_speed_field("03:24-04:39-1.2");
        assert_eq!(hint.speed_segments.len(), 1);
        assert!((hint.speed_segments[0].rate - 1.2).abs() < 1e-6);
    }

    #[test]
    fn opaque_token_yields_no_speed_windows() {
        // Episode 06 carries the copyright token instead of timings.
        let ep6 = &goblin().groups[0].episodes[5];
        assert!(ep6.sources[0].hint.speed_segments.is_empty());
    }

    #[test]
    fn playable_count_ignores_empty_slots() {
        assert_eq!(goblin().playable_count(), 6);
    }

    #[test]
    fn ram_audio_fallback_is_captured() {
        let blob = parse_payload(
            "{TT Thuyết Minh}(TS Muse)|03;https://www.youtube.com/watch?v=tGhAN3ebPfs;05:48-06:40,08:31-09:00-0.9;a=https://archive.org/download/x/03.m4a,m;ad=https://archive.org/download/x/ram.m4a",
        );
        let source = &blob.groups[0].episodes[0].sources[0];
        assert_eq!(
            source.dub_fallback_url.as_deref(),
            Some("https://archive.org/download/x/ram.m4a")
        );
        assert!((source.hint.speed_segments.last().unwrap().rate - 0.9).abs() < 1e-6);
    }

    #[test]
    fn glued_h_prefix_is_repaired() {
        let blob = parse_payload(
            "{TT Thuyết Minh}(TS Muse)|03;https://www.youtube.com/watch?v=Ss28bvA72wQ;;a00:05=hhttps://dn721903.ca.archive.org/0/items/x/03.m4a,m",
        );
        let dub = blob.groups[0].episodes[0].sources[0].dub.as_ref().unwrap();
        assert_eq!(dub.offset_ms, 5_000);
        assert!(dub.url.starts_with("https://dn721903.ca.archive.org"));
    }

    #[test]
    fn doubly_glued_h_prefix_is_repaired() {
        // Real posts contain `hhttps://…` as well as `https://…`.
        let dub = parse_audio_field("a00:01=hhttps://dn.example.org/a/01.m4a,m").unwrap();
        assert_eq!(dub.url, "https://dn.example.org/a/01.m4a");
        assert!(dub.mute_video);
    }

    #[test]
    fn trailer_groups_sort_after_real_episodes() {
        let blob = parse_payload(
            "{TT Trailer}(TS YTB)|Trailer 1; |{TT Thuyết Minh}(TS Muse)|01;https://www.youtube.com/watch?v=u0KSXP3vBXA;;a00:05.500=https://archive.org/download/h/01.m4a,m",
        );
        assert_eq!(blob.groups.len(), 1);
        assert_eq!(blob.groups[0].label, "Thuyết Minh");
    }

    #[test]
    fn offset_parsing_handles_sign_and_precision() {
        assert_eq!(offset_ms("00:00.150"), 150);
        assert_eq!(offset_ms("00:05"), 5_000);
        assert_eq!(offset_ms("-00:01.200"), -1_200);
        assert_eq!(offset_ms("01:02:03"), 3_723_000);
        assert_eq!(offset_ms(""), 0);
    }

    #[test]
    fn youtube_id_variants() {
        assert_eq!(
            youtube_id("https://www.youtube.com/watch?v=YUeyLeYdnIs?si=dRlKcYVESTsEaE33")
                .as_deref(),
            Some("YUeyLeYdnIs")
        );
        assert_eq!(
            youtube_id("https://youtu.be/B-o3kY12aBo").as_deref(),
            Some("B-o3kY12aBo")
        );
        assert_eq!(
            youtube_id("https://www.youtube.com/embed/B-o3kY12aBo").as_deref(),
            Some("B-o3kY12aBo")
        );
        assert_eq!(youtube_id("https://example.com/video.mp4"), None);
    }

    #[test]
    fn extract_payload_reads_between_markers() {
        let html = "<div>noise</div>[id]01;x[/id]<p>after</p>";
        assert_eq!(extract_payload(html), Some("01;x"));
        assert_eq!(extract_payload("<p>nothing</p>"), None);
    }
}
