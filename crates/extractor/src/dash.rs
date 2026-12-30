//! Reads DASH manifests (ISO/IEC 23009-1).

use roxmltree::{Document, Node};
use std::cell::Cell;
use std::collections::HashMap;
use url::Url;

use crate::hls::{ByteRange, InitSection, MediaPlaylist, Segment, parse_codecs};
use crate::{Codec, ExtractError, Format, Protocol, Result, page};

/// Nothing real is longer, and a broken manifest must not fill the memory.
const MAX_SEGMENTS: usize = 200_000;
/// For the segments of all streams together.
const MAX_BYTES: usize = 256 << 20;

/// Lists the manifest's streams. Subtitles, previews and other languages are left out.
pub fn formats(text: &str, base_url: &Url) -> Result<Vec<Format>> {
    let broken = |what: &str| ExtractError::SiteChanged(format!("DASH manifest: {what}"));
    let doc = Document::parse(text).map_err(|e| broken(&e.to_string()))?;
    let mpd = doc.root_element();
    if mpd.tag_name().name() != "MPD" {
        return Err(broken("no MPD"));
    }
    if mpd.attribute("type") == Some("dynamic") {
        return Err(ExtractError::Live);
    }
    let base = join_base(base_url, mpd);
    let total = mpd.attribute("mediaPresentationDuration").and_then(seconds);
    let periods: Vec<Node> = children(mpd, "Period").collect();

    let mut streams: Vec<Stream> = Vec::new();
    let mut protected = false;
    let budget = Cell::new(MAX_BYTES);
    let mut start = 0.0;
    for (i, period) in periods.iter().enumerate() {
        start = period.attribute("start").and_then(seconds).unwrap_or(start);
        let next = periods.get(i + 1);
        let duration = period
            .attribute("duration")
            .and_then(seconds)
            .or_else(|| Some(next?.attribute("start").and_then(seconds)? - start))
            .or_else(|| Some(total.filter(|_| next.is_none())? - start));
        let found = period_streams(*period, &base, duration, &budget, &mut protected)?;
        start += duration.unwrap_or(0.0);
        if i == 0 {
            streams = found;
            continue;
        }
        // A stream is only useful if every period continues it.
        let mut found: Vec<Option<Stream>> = found.into_iter().map(Some).collect();
        streams.retain_mut(|stream| {
            let next = found
                .iter_mut()
                .find(|s| s.as_ref().is_some_and(|s| stream.continues_in(s)));
            next.and_then(Option::take)
                .is_some_and(|next| stream.append(next))
        });
    }

    if streams.is_empty() {
        return Err(if protected {
            ExtractError::Drm
        } else if periods.len() > 1 {
            ExtractError::Unsupported("DASH with changing periods".to_string())
        } else {
            broken("no streams")
        });
    }
    Ok(streams.into_iter().map(|s| s.format).collect())
}

struct Stream {
    id: String,
    format: Format,
}

impl Stream {
    fn continues_in(&self, next: &Self) -> bool {
        let same_kind = self.format.video == next.format.video
            && self.format.audio == next.format.audio
            && self.format.height == next.format.height;
        same_kind && (self.id == next.id || self.format.bitrate == next.format.bitrate)
    }

    fn append(&mut self, next: Self) -> bool {
        match (&mut self.format.protocol, next.format.protocol) {
            (Protocol::Segments(all), Protocol::Segments(more)) => {
                all.segments.extend(more.segments);
                true
            }
            _ => false,
        }
    }
}

fn period_streams(
    period: Node,
    base: &Url,
    duration: Option<f64>,
    budget: &Cell<usize>,
    protected: &mut bool,
) -> Result<Vec<Stream>> {
    let base = join_base(base, period);
    let sets: Vec<Node> = children(period, "AdaptationSet")
        .filter(|set| !is_preview(*set))
        .collect();
    let sound: Vec<&Node> = sets.iter().filter(|s| kind(**s) == "audio").collect();
    // The main language, or else the one listed first.
    let main_sound = sound
        .iter()
        .find(|s| roles(***s).any(|role| role == "main"))
        .or(sound.first())
        .copied();
    let language = main_sound.and_then(|s| s.attribute("lang"));

    let mut streams = Vec::new();
    for set in &sets {
        let is_audio = kind(*set) == "audio";
        let other_role = roles(*set).next().is_some() && !roles(*set).any(|role| role == "main");
        if is_audio && Some(set) != main_sound && (set.attribute("lang") != language || other_role)
        {
            continue;
        }
        let set_base = join_base(&base, *set);
        for rep in children(*set, "Representation") {
            let mime = inherited("mimeType", rep, *set)
                .or(set.attribute("contentType"))
                .unwrap_or("");
            if !mime.starts_with("video") && !mime.starts_with("audio") {
                continue;
            }
            if children(rep, "ContentProtection")
                .chain(children(*set, "ContentProtection"))
                .next()
                .is_some()
            {
                *protected = true;
                continue;
            }
            let (mut video, mut audio) = parse_codecs(inherited("codecs", rep, *set));
            if mime.starts_with("audio") {
                video = Codec::None;
            } else if video == Codec::Unknown && !sound.is_empty() {
                audio = Codec::None;
            }
            let base = join_base(&set_base, rep);
            let source = Source {
                levels: [rep, *set, period],
                rep,
                base: &base,
                duration,
                budget,
            };
            let (url, protocol) = match source.segments()? {
                Some(segments) if segments.is_empty() => continue,
                Some(segments) => {
                    let playlist = MediaPlaylist {
                        segments,
                        ..MediaPlaylist::default()
                    };
                    (base.to_string(), Protocol::Segments(playlist))
                }
                None => (base.to_string(), Protocol::Http),
            };
            let number = |name| inherited(name, rep, *set).and_then(|v| v.parse().ok());
            streams.push(Stream {
                id: rep.attribute("id").unwrap_or("").to_string(),
                format: Format {
                    url,
                    protocol,
                    width: number("width"),
                    height: number("height"),
                    bitrate: rep.attribute("bandwidth").and_then(|v| v.parse().ok()),
                    video,
                    audio,
                    ..Format::default()
                },
            });
        }
    }
    Ok(streams)
}

/// Where the segments of one representation are described. Attributes that it lacks come from
/// the levels above.
struct Source<'a, 'i> {
    levels: [Node<'a, 'i>; 3],
    rep: Node<'a, 'i>,
    base: &'a Url,
    /// Of the period, in seconds.
    duration: Option<f64>,
    /// How many bytes the manifest's segments may still take.
    budget: &'a Cell<usize>,
}

impl<'a, 'i> Source<'a, 'i> {
    /// The elements with this name, from the innermost level to the outermost.
    fn elements(&self, name: &'static str) -> Vec<Node<'a, 'i>> {
        self.levels
            .iter()
            .filter_map(|level| children(*level, name).next())
            .collect()
    }

    /// `None` if the representation is one plain file.
    fn segments(&self) -> Result<Option<Vec<Segment>>> {
        let templates = self.elements("SegmentTemplate");
        if !templates.is_empty() {
            return self.template_segments(&templates).map(Some);
        }
        let lists = self.elements("SegmentList");
        if !lists.is_empty() {
            return self.list_segments(&lists).map(Some);
        }
        Ok(None)
    }

    fn template_segments(&self, templates: &[Node]) -> Result<Vec<Segment>> {
        let attr = |name: &str| templates.iter().find_map(|t| t.attribute(name));
        let number = |name: &str| attr(name).and_then(|v| v.parse::<u64>().ok());
        let missing = |what: &str| ExtractError::missing(&format!("DASH {what}"));
        let media = attr("media").ok_or_else(|| missing("media template"))?;
        let init = attr("initialization")
            .map(|template| self.link(&self.fill(template, 0, 0)))
            .transpose()?
            .map(|url| InitSection {
                url,
                range: None,
                key: None,
            });
        let first = number("startNumber").unwrap_or(1);
        let timescale = number("timescale").filter(|n| *n > 0).unwrap_or(1);
        let end = self.duration.map(|d| d * timescale as f64);

        let timeline = templates
            .iter()
            .find_map(|t| children(*t, "SegmentTimeline").next());
        let times: Vec<u64> = match (timeline, number("duration").filter(|d| *d > 0)) {
            (Some(timeline), _) => {
                let offset = number("presentationTimeOffset").unwrap_or(0);
                timeline_starts(timeline, end.map(|end| end as u64 + offset))?
            }
            (None, Some(length)) => {
                let last =
                    number("endNumber").map(|last| last.saturating_add(1).saturating_sub(first));
                let count = last
                    .or_else(|| {
                        // A tiny rounding error must not ask for a segment that does not exist.
                        Some((end? / length as f64 - 1e-3).ceil().max(1.0) as u64)
                    })
                    .ok_or_else(|| missing("duration"))?;
                if count > MAX_SEGMENTS as u64 {
                    return Err(too_long());
                }
                (0..count).map(|i| i.saturating_mul(length)).collect()
            }
            (None, None) => vec![0],
        };
        times
            .iter()
            .zip(first..)
            .map(|(time, number)| {
                let url = self.link(&self.fill(media, number, *time))?;
                self.segment(url, None, &init)
            })
            .collect()
    }

    fn list_segments(&self, lists: &[Node]) -> Result<Vec<Segment>> {
        let link = |node: Node, url: &str, range: &str| -> Result<(String, Option<ByteRange>)> {
            let url = self.link(node.attribute(url).unwrap_or(""))?;
            Ok((url, node.attribute(range).and_then(byte_range)))
        };
        let init = lists
            .iter()
            .find_map(|list| children(*list, "Initialization").next())
            .map(|node| link(node, "sourceURL", "range"))
            .transpose()?
            .map(|(url, range)| InitSection {
                url,
                range,
                key: None,
            });
        lists
            .iter()
            .find(|list| children(**list, "SegmentURL").next().is_some())
            .into_iter()
            .flat_map(|list| children(*list, "SegmentURL"))
            .map(|node| {
                let (url, range) = link(node, "media", "mediaRange")?;
                self.segment(url, range, &init)
            })
            .collect()
    }

    fn segment(
        &self,
        url: String,
        range: Option<ByteRange>,
        init: &Option<InitSection>,
    ) -> Result<Segment> {
        let init_url = init.as_ref().map_or(0, |init| init.url.len());
        let size = size_of::<Segment>() + url.len() + init_url;
        let left = self.budget.get().checked_sub(size).ok_or_else(too_long)?;
        self.budget.set(left);
        Ok(Segment {
            url,
            range,
            key: None,
            init: init.clone(),
        })
    }

    fn link(&self, address: &str) -> Result<String> {
        if address.is_empty() {
            return Ok(self.base.to_string());
        }
        let url = self.base.join(address);
        let url = url.map_err(|_| ExtractError::missing("DASH segment address"))?;
        Ok(url.to_string())
    }

    /// Replaces `$Number$`, `$Time%05d$` and the like.
    fn fill(&self, template: &str, number: u64, time: u64) -> String {
        let values = HashMap::from([
            ("RepresentationID", self.rep.attribute("id").unwrap_or("")),
            ("Bandwidth", self.rep.attribute("bandwidth").unwrap_or("")),
        ]);
        let mut out = String::new();
        for (i, part) in template.split('$').enumerate() {
            if i % 2 == 0 {
                out.push_str(part);
                continue;
            }
            let (name, format) = part.split_once('%').unwrap_or((part, ""));
            let value = match name {
                "" => "$".to_string(),
                "Number" => number.to_string(),
                "Time" => time.to_string(),
                name => values.get(name).copied().unwrap_or("").to_string(),
            };
            let width: usize = format.trim_end_matches('d').parse().unwrap_or(0);
            out.push_str(&format!("{value:0>width$}", width = width.min(20)));
        }
        out
    }
}

/// The start of every segment. A negative repeat count lasts until the next entry or the end.
fn timeline_starts(timeline: Node, end: Option<u64>) -> Result<Vec<u64>> {
    let entries: Vec<Node> = children(timeline, "S").collect();
    let number = |node: &Node, name| node.attribute(name).and_then(|v| v.parse::<i64>().ok());
    let mut starts = Vec::new();
    let mut time = 0u64;
    for (i, entry) in entries.iter().enumerate() {
        time = number(entry, "t").map_or(time, |t| t.max(0) as u64);
        let length = number(entry, "d").unwrap_or(0).max(0) as u64;
        let count = match number(entry, "r").unwrap_or(0) {
            repeat if repeat >= 0 => repeat as u64 + 1,
            _ => {
                let next = entries.get(i + 1).and_then(|next| number(next, "t"));
                let until = next.map(|t| t.max(0) as u64).or(end);
                let until = until.ok_or_else(|| ExtractError::missing("DASH duration"))?;
                until.saturating_sub(time).div_ceil(length.max(1)).max(1)
            }
        };
        if count > (MAX_SEGMENTS - starts.len()) as u64 {
            return Err(too_long());
        }
        for _ in 0..count {
            starts.push(time);
            time = time.saturating_add(length);
        }
    }
    Ok(starts)
}

fn too_long() -> ExtractError {
    ExtractError::Unsupported("DASH manifest with too many segments".to_string())
}

fn children<'a, 'i: 'a>(
    node: Node<'a, 'i>,
    name: &'static str,
) -> impl Iterator<Item = Node<'a, 'i>> {
    node.children()
        .filter(move |child| child.is_element() && child.tag_name().name() == name)
}

fn inherited<'a>(name: &str, rep: Node<'a, '_>, set: Node<'a, '_>) -> Option<&'a str> {
    rep.attribute(name).or_else(|| set.attribute(name))
}

/// `video`, `audio` or something else.
fn kind<'a>(set: Node<'a, '_>) -> &'a str {
    let mime = set
        .attribute("contentType")
        .or_else(|| set.attribute("mimeType"))
        .or_else(|| children(set, "Representation").find_map(|rep| rep.attribute("mimeType")));
    mime.unwrap_or("").split('/').next().unwrap_or("")
}

fn roles<'a>(set: Node<'a, '_>) -> impl Iterator<Item = &'a str> {
    children(set, "Role").filter_map(|role| role.attribute("value"))
}

/// Whether the set only holds pictures for fast forward.
fn is_preview(set: Node) -> bool {
    children(set, "EssentialProperty")
        .chain(children(set, "SupplementalProperty"))
        .filter_map(|p| p.attribute("schemeIdUri"))
        .any(|scheme| scheme.contains("trickmode"))
}

fn join_base(base: &Url, node: Node) -> Url {
    children(node, "BaseURL")
        .find_map(|n| base.join(n.text()?.trim()).ok())
        .unwrap_or_else(|| base.clone())
}

fn seconds(text: &str) -> Option<f64> {
    page::parse_duration(text).map(|d| d.as_secs_f64())
}

/// Parses `100-199`.
fn byte_range(text: &str) -> Option<ByteRange> {
    let (first, last) = text.split_once('-')?;
    let (first, last): (u64, u64) = (first.parse().ok()?, last.parse().ok()?);
    Some(ByteRange {
        offset: first,
        length: last.checked_sub(first)?.checked_add(1)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(body: &str) -> Result<Vec<Format>> {
        let base = Url::parse("https://cdn.example/v/main.mpd").unwrap();
        let mpd = format!(
            r#"<MPD xmlns="urn:mpeg:dash:schema:mpd:2011" mediaPresentationDuration="PT5S">{body}</MPD>"#
        );
        formats(&mpd, &base)
    }

    fn urls(format: &Format) -> Vec<&str> {
        let Protocol::Segments(playlist) = &format.protocol else {
            panic!("not segments");
        };
        playlist
            .segments
            .iter()
            .map(|s| s.url.strip_prefix("https://cdn.example/v/").unwrap())
            .collect()
    }

    #[test]
    fn templates_are_filled_from_every_level() {
        let found = parse(
            r#"<Period><BaseURL>p/</BaseURL>
              <AdaptationSet mimeType="video/mp4">
                <SegmentTemplate timescale="10" duration="20" startNumber="0"
                  initialization="$RepresentationID$/i" media="$RepresentationID$/$Number%03d$-$Bandwidth$"/>
                <Representation id="hd" bandwidth="9" width="1280" height="720" codecs="avc1.4d"/>
              </AdaptationSet>
              <AdaptationSet contentType="audio">
                <Representation id="a" mimeType="audio/mp4">
                  <SegmentTemplate media="a$$/$Time$">
                    <SegmentTimeline><S t="7" d="2" r="1"/><S d="1"/></SegmentTimeline>
                  </SegmentTemplate>
                </Representation>
              </AdaptationSet></Period>"#,
        )
        .unwrap();
        assert_eq!(found.len(), 2);
        assert_eq!(found[0].height, Some(720));
        assert_eq!(found[0].video, Codec::Known("avc1.4d".into()));
        assert_eq!(found[0].audio, Codec::None);
        assert_eq!(urls(&found[0]), ["p/hd/000-9", "p/hd/001-9", "p/hd/002-9"]);
        assert_eq!(urls(&found[1]), ["p/a$/7", "p/a$/9", "p/a$/11"]);
        assert_eq!(found[1].video, Codec::None);
    }

    #[test]
    fn repeats_last_until_the_end() {
        let found = parse(
            r#"<Period><AdaptationSet mimeType="video/mp4"><Representation id="v">
              <SegmentTemplate media="$Time$"><SegmentTimeline><S d="2" r="-1"/></SegmentTimeline>
              </SegmentTemplate></Representation></AdaptationSet></Period>"#,
        )
        .unwrap();
        assert_eq!(urls(&found[0]), ["0", "2", "4"]);
    }

    #[test]
    fn lists_and_plain_files() {
        let found = parse(
            r#"<Period><AdaptationSet mimeType="video/mp4">
              <Representation id="1"><BaseURL>one.mp4</BaseURL><SegmentList>
                <Initialization range="0-9"/><SegmentURL mediaRange="10-29"/>
              </SegmentList></Representation>
              <Representation id="2"><BaseURL>two.mp4</BaseURL>
                <SegmentBase indexRange="10-20"/></Representation>
            </AdaptationSet></Period>"#,
        )
        .unwrap();
        assert_eq!(urls(&found[0]), ["one.mp4"]);
        let Protocol::Segments(playlist) = &found[0].protocol else {
            unreachable!()
        };
        let range = |offset, length| Some(ByteRange { offset, length });
        let segment = &playlist.segments[0];
        assert_eq!(segment.range, range(10, 20));
        assert_eq!(segment.init.as_ref().unwrap().range, range(0, 10));
        assert_eq!(found[1].url, "https://cdn.example/v/two.mp4");
        assert_eq!(found[1].protocol, Protocol::Http);
    }

    #[test]
    fn periods_are_joined() {
        let period = |name: &str| {
            format!(
                r#"<Period duration="PT1S"><AdaptationSet mimeType="video/mp4">
                  <SegmentTemplate media="{name}-$RepresentationID$" duration="1"/>
                  <Representation id="1" height="360"/></AdaptationSet></Period>"#
            )
        };
        let found = parse(&(period("a") + &period("b"))).unwrap();
        assert_eq!(urls(&found[0]), ["a-1", "b-1"]);
        let other = period("b")
            .replace("360", "720")
            .replace("id=\"1\"", "id=\"2\"");
        assert!(matches!(
            parse(&(period("a") + &other)),
            Err(ExtractError::Unsupported(_))
        ));
    }

    #[test]
    fn only_the_main_language_and_no_previews() {
        let set = |id: &str, attributes: &str, inner: &str| {
            format!(
                r#"<AdaptationSet {attributes}>{inner}
                  <Representation id="{id}"><BaseURL>{id}</BaseURL></Representation></AdaptationSet>"#
            )
        };
        let trick = r#"<EssentialProperty schemeIdUri="http://dashif.org/guidelines/trickmode"/>"#;
        let body = [
            "<Period>".to_string(),
            set("v", r#"mimeType="video/mp4""#, ""),
            set("t", r#"mimeType="video/mp4""#, trick),
            set("dub", r#"mimeType="audio/mp4" lang="en""#, ""),
            set(
                "ko",
                r#"mimeType="audio/mp4" lang="ko""#,
                r#"<Role value="main"/>"#,
            ),
            set(
                "desc",
                r#"mimeType="audio/mp4" lang="ko""#,
                r#"<Role value="description"/>"#,
            ),
            set("s", r#"mimeType="text/vtt""#, ""),
            "</Period>".to_string(),
        ]
        .concat();
        let found = parse(&body).unwrap();
        let names: Vec<_> = found.iter().map(|f| &f.url[22..]).collect();
        assert_eq!(names, ["v", "ko"]);
    }

    #[test]
    fn the_only_sound_is_kept_whatever_its_role() {
        let set = |id: &str, roles: &str| {
            format!(
                r#"<AdaptationSet mimeType="audio/mp4">{roles}
                  <Representation id="{id}"><BaseURL>{id}</BaseURL></Representation></AdaptationSet>"#
            )
        };
        let names = |sets: [String; 2]| -> Vec<String> {
            let found = parse(&format!("<Period>{}</Period>", sets.concat())).unwrap();
            found.iter().map(|f| f.url[22..].to_string()).collect()
        };
        let dub = r#"<Role value="dub"/>"#;
        let main = r#"<Role value="dub"/><Role value="main"/>"#;
        let comments = r#"<Role value="commentary"/>"#;
        assert_eq!(names([set("a", comments), set("b", main)]), ["b"]);
        assert_eq!(names([set("a", dub), set("b", dub)]), ["a"]);
    }

    #[test]
    fn segments_are_neither_guessed_nor_unlimited() {
        let base = Url::parse("https://cdn.example/").unwrap();
        let open_end = r#"<MPD><Period><AdaptationSet mimeType="video/mp4"><Representation>
            <SegmentTemplate media="$Time$"><SegmentTimeline><S d="2" r="-1"/></SegmentTimeline>
            </SegmentTemplate></Representation></AdaptationSet></Period></MPD>"#;
        let result = formats(open_end, &base);
        assert!(matches!(result, Err(ExtractError::SiteChanged(_))));

        let huge = |last: u32, streams: usize| {
            parse(&format!(
                r#"<Period><AdaptationSet mimeType="video/mp4">
                  <SegmentTemplate media="$Number$" duration="1" endNumber="{last}"/>{}
                </AdaptationSet></Period>"#,
                "<Representation/>".repeat(streams)
            ))
        };
        let refused = |r| matches!(r, Err(ExtractError::Unsupported(_)));
        assert!(refused(huge(999_999_999, 1)));
        assert!(refused(huge(150_000, 40)));
        assert_eq!(huge(10_000, 20).unwrap().len(), 20);
    }

    #[test]
    fn unusable_manifests_are_explained() {
        let base = Url::parse("https://cdn.example/").unwrap();
        let live = formats(r#"<MPD type="dynamic"/>"#, &base);
        assert_eq!(live, Err(ExtractError::Live));
        let drm = parse(
            r#"<Period><AdaptationSet mimeType="video/mp4"><ContentProtection/>
              <Representation id="1"/></AdaptationSet></Period>"#,
        );
        assert_eq!(drm, Err(ExtractError::Drm));
        for broken in ["", "<html></html>", "<MPD></MPD>"] {
            let result = formats(broken, &base);
            assert!(matches!(result, Err(ExtractError::SiteChanged(_))));
        }
    }
}
