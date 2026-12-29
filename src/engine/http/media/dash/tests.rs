use super::*;

const VOD: &str = r#"<?xml version="1.0"?>
<MPD xmlns="urn:mpeg:dash:schema:mpd:2011" type="static" mediaPresentationDuration="PT4.05S">
  <BaseURL>parts/</BaseURL>
  <Period start="PT0S">
    <AdaptationSet mimeType="video/mp4" codecs="avc1.4D401F">
      <SegmentTemplate timescale="100" duration="200" startNumber="9" initialization="$RepresentationID$/init.mp4" media="$RepresentationID$/$Bandwidth$-$$-$Number%03d$.m4s"/>
      <Representation id="small" width="640" height="360" bandwidth="440000"/>
      <Representation id="large" width="1280" height="720" bandwidth="1500000"/>
    </AdaptationSet>
    <AdaptationSet contentType="audio" lang="en">
      <Representation id="en" bandwidth="128000" codecs="mp4a.40.2">
        <SegmentTemplate timescale="10" media="en-$Time$.m4s" initialization="en.mp4">
          <SegmentTimeline><S d="20" r="-1"/></SegmentTimeline>
        </SegmentTemplate>
      </Representation>
    </AdaptationSet>
    <AdaptationSet mimeType="audio/mp4" lang="fr">
      <Role schemeIdUri="urn:mpeg:dash:role:2011" value="main"/>
      <Representation id="fr" bandwidth="96000">
        <SegmentTemplate timescale="10" media="fr-$Time$.m4s" initialization="fr.mp4">
          <SegmentTimeline><S t="0" d="13" r="-1"/><S t="39" d="2"/></SegmentTimeline>
        </SegmentTemplate>
      </Representation>
    </AdaptationSet>
    <AdaptationSet contentType="text" lang="en"><Representation mimeType="text/vtt"><BaseURL>en.vtt</BaseURL></Representation></AdaptationSet>
  </Period>
</MPD>"#;

fn plans(body: &str) -> Result<Vec<Variant>> {
    parse(
        &Url::parse("https://media.example/movie/film.mpd")?,
        body.as_bytes(),
    )
}

#[test]
fn language_choice_stays_with_each_video_and_the_default_is_first() -> Result<()> {
    let streams = plans(VOD)?;
    assert_eq!(streams.len(), 4);
    assert!(streams.iter().all(|v| v.video && v.subtitles));
    assert_eq!(streams[0].resolution, Some((1280, 720)));
    assert_eq!(streams[0].language.as_deref(), Some("fr"));
    assert_eq!(streams[1].language.as_deref(), Some("en"));
    assert_eq!(streams[2].resolution, Some((640, 360)));
    assert_eq!(streams[2].language.as_deref(), Some("fr"));
    assert!(Arc::ptr_eq(&streams[0].clip, &streams[1].clip));
    assert_eq!(streams[0].bandwidth, 1_596_000);
    let clip = &streams[0].clip;
    assert!(clip.mp4);
    assert_eq!(clip.items.len(), 4);
    assert_eq!(clip.starts_us, [0, 2_000_000, 4_000_000]);
    assert_eq!(clip.items[0].url.path(), "/movie/parts/large/init.mp4");
    assert_eq!(
        clip.items[3].url.path(),
        "/movie/parts/large/1500000-$-011.m4s"
    );
    let french = streams[0].audio.as_ref().unwrap();
    assert_eq!(french.starts_us, [0, 1_300_000, 2_600_000, 3_900_000]);
    assert_eq!(french.items[4].url.path(), "/movie/parts/fr-39.m4s");
    let english = streams[1].audio.as_ref().unwrap();
    assert_eq!(english.items[3].url.path(), "/movie/parts/en-40.m4s");
    Ok(())
}

const LIST: &str = r#"<MPD><Period>
  <AdaptationSet mimeType="audio/mp4" lang="ja">
    <Representation id="snd" bandwidth="96000">
      <BaseURL>track.mp4</BaseURL>
      <SegmentList>
        <Initialization range="0-19"/>
        <SegmentURL mediaRange="20-29"/>
        <SegmentURL mediaRange="30-49"/>
      </SegmentList>
    </Representation>
  </AdaptationSet>
</Period></MPD>"#;

#[test]
fn audio_only_segment_list_uses_inclusive_dash_ranges() -> Result<()> {
    let streams = plans(LIST)?;
    assert_eq!(streams.len(), 1);
    assert!(!streams[0].video);
    assert!(streams[0].audio.is_none());
    assert_eq!(streams[0].language.as_deref(), Some("ja"));
    let clip = &streams[0].clip;
    assert!(clip.starts_us.is_empty());
    assert_eq!(clip.known_length(), Some(50));
    assert_eq!(clip.items[1].span, Some((20, 30)));
    assert!(
        clip.items
            .iter()
            .all(|item| item.url.path() == "/movie/track.mp4")
    );
    Ok(())
}

#[test]
fn segment_list_with_separate_files_keeps_query_escaping_and_exact_times() -> Result<()> {
    let list = r#"<MPD><Period><BaseURL>../audio/</BaseURL>
        <AdaptationSet contentType="audio">
            <SegmentList timescale="48000" duration="1024">
                <Initialization sourceURL="init.mp4"/>
            </SegmentList>
            <Representation bandwidth="64000" id="a">
                <SegmentList>
                    <SegmentURL media="a.m4s?v=1&amp;x=2"/>
                    <SegmentURL media="b.m4s"/>
                    <SegmentURL media="c.m4s"/>
                </SegmentList>
            </Representation>
        </AdaptationSet>
    </Period></MPD>"#;
    let streams = plans(list)?;
    let clip = &streams[0].clip;
    assert_eq!(clip.items[0].url.path(), "/audio/init.mp4");
    assert_eq!(
        clip.items[1].url.as_str(),
        "https://media.example/audio/a.m4s?v=1&x=2"
    );
    assert_eq!(clip.items[3].url.path(), "/audio/c.m4s");
    assert_eq!(clip.starts_us, [0, 21_333, 42_666]);
    assert_eq!(clip.known_length(), None);
    Ok(())
}

#[test]
fn duplicate_or_overlapping_list_items_are_not_stitched_into_a_movie() {
    for range in ["20-29", "29-49", "0-19"] {
        assert!(plans(&LIST.replace("30-49", range)).is_err(), "{range}");
    }
}

#[test]
fn explicit_private_sources_cannot_expand_internal_media_links() -> Result<()> {
    for source in [
        "https://192.168.1.10/film.mpd",
        "https://host.local/film.mpd",
        "https://[fd00::1]/film.mpd",
    ] {
        assert!(parse(&Url::parse(source)?, LIST.as_bytes()).is_err());
    }
    Ok(())
}

#[test]
fn an_empty_declared_audio_set_cannot_degrade_to_silent_video() {
    let body = r#"<MPD><Period duration="PT1S">
      <AdaptationSet contentType="video">
        <SegmentTemplate duration="1" media="$Number$.m4s" initialization="init.mp4"/>
        <Representation bandwidth="500000"/>
      </AdaptationSet>
      <AdaptationSet contentType="audio"/>
    </Period></MPD>"#;
    assert!(plans(body).is_err());
}

#[test]
fn rejects_impossible_periods_and_expensive_xml_before_expanding_segments() {
    let attributes = (0..1024).map(|i| format!(" a{i}='x'")).collect::<String>();
    let nested = format!("{}{}", "<extra>".repeat(100), "</extra>".repeat(100));
    for body in [
        LIST.replace("<MPD>", &format!("<MPD{attributes}>")),
        LIST.replace("<Period>", &format!("<Period>{nested}")),
        VOD.replace("start=\"PT0S\"", "start=\"PT1S\" duration=\"PT4S\""),
        VOD.replace("start=\"PT0S\"", "start=\"PT18446744073709551615H\""),
        VOD.replace("startNumber=\"9\"", "startNumber=\"18446744073709551615\""),
        VOD.replace("media=\"fr-", "media=\"https://evil.example/fr-"),
        VOD.replace("id=\"small\"", "id=\"../x\""),
    ] {
        assert!(plans(&body).is_err());
    }
}

#[test]
fn end_number_limits_a_static_template_without_a_duration_on_the_period() -> Result<()> {
    let raw = r#"<MPD><Period><AdaptationSet contentType="video">
      <SegmentTemplate initialization="init.mp4" media="v-$Number$.m4s"
         timescale="1000" duration="500" startNumber="0" endNumber="2"/>
      <Representation bandwidth="1000"/>
    </AdaptationSet></Period></MPD>"#;
    let streams = plans(raw)?;
    let clip = &streams[0].clip;
    assert_eq!(clip.starts_us, [0, 500_000, 1_000_000]);
    assert_eq!(clip.items[1].url.path(), "/movie/v-0.m4s");
    assert_eq!(clip.items[3].url.path(), "/movie/v-2.m4s");
    Ok(())
}

#[test]
fn inherited_timeline_supports_a_finite_window_and_preserves_raw_time() -> Result<()> {
    let body = r#"<MPD><Period duration="PT0H0M2.5S">
    <SegmentTemplate timescale="4" media="seg-$Time%05d$.m4s" presentationTimeOffset="12">
      <SegmentTimeline><S t="12" d="3" r="1"/><S d="4"/></SegmentTimeline>
    </SegmentTemplate>
    <AdaptationSet contentType="video">
      <Representation id="v" bandwidth="9">
        <SegmentTemplate initialization="$RepresentationID$.mp4"/>
      </Representation>
    </AdaptationSet>
    </Period></MPD>"#;
    let streams = plans(body)?;
    assert!(streams[0].video && streams[0].audio.is_none());
    let clip = &streams[0].clip;
    assert_eq!(clip.starts_us, [0, 750_000, 1_500_000]);
    assert_eq!(clip.items[3].url.path(), "/movie/seg-00018.m4s");
    Ok(())
}

#[test]
fn rejects_live_protected_external_or_unbounded_manifests() {
    for body in [
        VOD.replace("static", "dynamic"),
        VOD.replace("static", "other"),
        VOD.replace("<Period ", "<Period/><Period "),
        VOD.replace("<Role ", "<ContentProtection/><Role "),
        LIST.replace(
            "<MPD>",
            "<!DOCTYPE MPD [<!ENTITY x SYSTEM 'file:///secret'>]><MPD>",
        ),
        LIST.replace(
            "<Period>",
            "<Period xmlns:xlink='http://www.w3.org/1999/xlink' xlink:href='a'>",
        ),
        LIST.replace("0-19", "19-0"),
        LIST.replace("20-29", "0-33554432"),
        LIST.replace("30-49", "30-18446744073709551615"),
        LIST.replace("track.mp4", "https://127.0.0.1/track.mp4"),
        LIST.replace("track.mp4", "https://another.example/track.mp4"),
        LIST.replace("track.mp4", "track.mp4?auth=SECRET"),
        VOD.replace("$Number%03d$", "$Number%999999999d$"),
        VOD.replace("PT4.05S", "PT300000000S"),
        VOD.replace("r=\"-1\"", "r=\"99999999\""),
        VOD.replace("d=\"13\"", "d=\"0\""),
        VOD.replace("timescale=\"100\"", "timescale=\"0\""),
        VOD.replace("t=\"39\"", "t=\"38\""),
        VOD.replace("mediaPresentationDuration=\"PT4.05S\"", ""),
        VOD.replace("avc1.4D401F", "vp09"),
        VOD.replace("parts/", "file:///secret"),
    ] {
        assert!(plans(&body).is_err(), "{body}");
    }
}
