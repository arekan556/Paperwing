use super::{
    fixtures::{self, atom},
    init, validate_init,
};
use anyhow::Result;

fn positions(bytes: &[u8], tag: &[u8; 4]) -> Vec<usize> {
    bytes
        .windows(4)
        .enumerate()
        .filter_map(|(i, w)| (w == tag).then_some(i + 4))
        .collect()
}

fn numbers(bytes: &[u8], tag: &[u8; 4], offset: usize) -> Vec<u32> {
    positions(bytes, tag)
        .iter()
        .map(|p| u32::from_be_bytes(bytes[p + offset..p + offset + 4].try_into().unwrap()))
        .collect()
}

fn change(bytes: &mut [u8], tag: &[u8; 4], offset: usize, value: u32) {
    let p = positions(bytes, tag)[0] + offset;
    bytes[p..p + 4].copy_from_slice(&value.to_be_bytes());
}

#[test]
fn pairs_same_id_tracks_and_preserves_independent_media_clocks() -> Result<()> {
    let (_, bytes) = init(&fixtures::init(true), &fixtures::init(false))?;
    assert_eq!(&bytes[4..8], b"ftyp");
    let ftyp = u32::from_be_bytes(bytes[0..4].try_into()?) as usize;
    assert_eq!(&bytes[ftyp + 4..ftyp + 8], b"moov");
    assert_eq!(
        u32::from_be_bytes(bytes[ftyp..ftyp + 4].try_into()?) as usize,
        bytes.len() - ftyp
    );
    assert_eq!(numbers(&bytes, b"mvhd", 96), [3]);
    assert_eq!(numbers(&bytes, b"tkhd", 12), [1, 2]);
    assert_eq!(numbers(&bytes, b"trex", 4), [1, 2]);
    assert_eq!(numbers(&bytes, b"mdhd", 12), [90_000, 48_000]);
    assert_eq!(positions(&bytes, b"mvex").len(), 1);
    assert_eq!(positions(&bytes, b"avc1").len(), 1);
    assert_eq!(positions(&bytes, b"mp4a").len(), 1);
    Ok(())
}

#[test]
fn refuses_mismatched_clocks_roles_and_sample_descriptions() -> Result<()> {
    let video = fixtures::init(true);
    let audio = fixtures::init(false);
    validate_init(&video, true)?;
    validate_init(&audio, false)?;
    assert!(init(&audio, &video).is_err());
    for (tag, offset, value) in [
        (b"mvhd", 12, 0),
        (b"mdhd", 12, 0),
        (b"trex", 4, 99),
        (b"trex", 8, 2),
        (b"stsd", 4, 0),
        (b"stsz", 8, 1),
        (b"url ", 0, 0),
        (b"esds", 4, 0),
        (b"esds", 24, 0),
    ] {
        let mut altered = audio.clone();
        change(&mut altered, tag, offset, value);
        assert!(init(&video, &altered).is_err(), "{tag:?} + {offset}");
    }
    let mut altered = video.clone();
    change(&mut altered, b"avcC", 0, 0);
    assert!(init(&altered, &audio).is_err());
    Ok(())
}

#[test]
fn refuses_encryption_and_incomplete_or_duplicate_boxes() -> Result<()> {
    let video = fixtures::init(true);
    let audio = fixtures::init(false);
    init(&video, &audio)?;
    for tag in [b"pssh", b"uuid", b"senc", b"moov", b"mdat"] {
        let mut altered = video.clone();
        altered.extend(atom(tag, &[0; 8]));
        assert!(init(&altered, &audio).is_err());
    }
    for (tag, new) in [
        (b"avc1", b"encv"),
        (b"avcC", b"sinf"),
        (b"stsc", b"saio"),
        (b"trex", b"tenc"),
    ] {
        let mut altered = video.clone();
        let p = positions(&altered, tag)[0];
        altered[p - 4..p].copy_from_slice(new);
        assert!(init(&altered, &audio).is_err());
    }
    for cut in 0..video.len() {
        assert!(init(&video[..cut], &audio).is_err());
    }
    Ok(())
}

#[test]
fn removes_stale_indexes_and_keeps_moof_relative_payloads_exact() -> Result<()> {
    let (mut mux, _) = init(&fixtures::init(true), &fixtures::init(false))?;
    for (video, seq, id) in [(true, 21, 1), (false, 22, 2)] {
        let mut original = fixtures::fragment(video, 7);
        let input = [
            atom(b"styp", b"iso6\0\0\0\x01iso6"),
            atom(b"sidx", &[0; 32]),
            original.clone(),
        ]
        .concat();
        let result = mux.fragment(video, seq, &input)?;
        change(&mut original, b"tfhd", 4, id);
        change(&mut original, b"mfhd", 4, seq);
        assert_eq!(result, original);
    }
    Ok(())
}

#[test]
fn rejects_damaged_runs_offsets_and_samples() -> Result<()> {
    let (mut mux, _) = init(&fixtures::init(true), &fixtures::init(false))?;
    mux.fragment(true, 1, &fixtures::fragment(true, 0))?;
    let good = fixtures::fragment(true, 1);
    for (tag, offset, value) in [
        (b"tfhd", 0, 0x20039),
        (b"tfhd", 4, 2),
        (b"tfhd", 8, 0),
        (b"tfhd", 12, 395),
        (b"tfdt", 4, u32::MAX),
        (b"tfdt", 8, 0),
        (b"trun", 4, u32::MAX),
        (b"trun", 8, 107),
        (b"trun", 8, 109),
        (b"trun", 8, u32::MAX),
        (b"mdat", 0, 50),
    ] {
        let mut bad = good.clone();
        change(&mut bad, tag, offset, value);
        assert!(mux.fragment(true, 2, &bad).is_err(), "{tag:?} + {offset}");
    }
    for cut in 0..good.len() {
        assert!(mux.fragment(true, 2, &good[..cut]).is_err());
    }
    assert!(
        mux.fragment(true, 2, &[good.clone(), atom(b"senc", &[0; 12])].concat())
            .is_err()
    );
    assert!(
        mux.fragment(true, 2, &[good.clone(), good.clone()].concat())
            .is_err()
    );
    mux.fragment(true, 2, &good)?;
    Ok(())
}

#[test]
fn restores_each_track_clock_and_refuses_gaps_replays_and_unpaired_tails() -> Result<()> {
    let make = || init(&fixtures::init(true), &fixtures::init(false));
    let (mut mux, _) = make()?;
    mux.fragment(true, 1, &fixtures::fragment(true, 0))?;
    assert!(mux.finish().is_err());
    mux.fragment(false, 2, &fixtures::fragment(false, 0))?;
    mux.finish()?;
    let ends = mux.ends();
    assert_eq!(ends, [Some(1920), Some(1024)]);
    let (mut next, _) = make()?;
    next.restore(ends);
    assert!(
        next.fragment(false, 3, &fixtures::fragment(false, 0))
            .is_err()
    );
    assert!(
        next.fragment(false, 3, &fixtures::fragment(false, 2))
            .is_err()
    );
    next.fragment(false, 3, &fixtures::fragment(false, 1))?;
    next.fragment(true, 4, &fixtures::fragment(true, 1))?;
    next.finish()?;
    next.restore([Some(900_000), Some(1024)]);
    assert!(next.finish().is_err());
    Ok(())
}

#[test]
fn honors_run_overrides_trex_defaults_and_implicit_second_run_start() -> Result<()> {
    use fixtures::words;
    let mut audio = fixtures::init(false);
    change(&mut audio, b"trex", 12, 1024);
    change(&mut audio, b"trex", 16, 7);
    let (mut mux, _) = init(&fixtures::init(true), &audio)?;
    let traf = atom(
        b"traf",
        &[
            words(b"tfhd", &[2, 7, 1]),
            words(b"tfdt", &[0, 4096]),
            words(b"trun", &[0x1000f01, 1, 128, 512, 7, 0, u32::MAX]),
            words(b"trun", &[0, 1]),
        ]
        .concat(),
    );
    let mut data = atom(b"moof", &[words(b"mfhd", &[0, 8]), traf].concat());
    assert_eq!(data.len() + 8, 128);
    data.extend(atom(
        b"mdat",
        &fixtures::fragment(false, 0)[108..].repeat(2),
    ));
    mux.fragment(false, 8, &data)?;
    assert_eq!(mux.ends(), [None, Some(5632)]);
    Ok(())
}

#[test]
fn refuses_out_of_order_sequence_numbers_and_overflowing_timestamps() -> Result<()> {
    let (mut mux, _) = init(&fixtures::init(true), &fixtures::init(false))?;
    let first = fixtures::fragment(true, 0);
    assert!(mux.fragment(true, 0, &first).is_err());
    mux.fragment(true, 1, &first)?;
    let second = fixtures::fragment(true, 1);
    assert!(mux.fragment(true, 1, &second).is_err());
    assert!(mux.fragment(true, 3, &second).is_err());
    let mut overflow = fixtures::fragment(false, 0);
    change(&mut overflow, b"tfdt", 4, u32::MAX);
    change(&mut overflow, b"tfdt", 8, u32::MAX);
    assert!(mux.fragment(false, 2, &overflow).is_err());
    assert_eq!(mux.ends(), [Some(1920), None]);
    mux.fragment(true, 2, &second)?;
    Ok(())
}

// Adjust just the ancestor sizes of a hand-edited test box.
fn resize(bytes: &mut [u8], ancestors: &[&[u8; 4]], delta: u32) {
    for tag in ancestors {
        let p = positions(bytes, tag)[0] - 8;
        let size = u32::from_be_bytes(bytes[p..p + 4].try_into().unwrap());
        bytes[p..p + 4].copy_from_slice(&(size + delta).to_be_bytes());
    }
}

#[test]
fn preserves_padded_aac_descriptors_and_real_edit_offsets() -> Result<()> {
    use fixtures::words;
    let mut audio = fixtures::init(false);
    // Four-byte descriptor lengths, including an AAC-LC SBR-absent extension.
    let esds = atom(
        b"esds",
        &[
            0, 0, 0, 0, 3, 128, 128, 128, 37, 0, 7, 0, 4, 128, 128, 128, 23, 64, 21, 0, 0, 0, 0, 0,
            0, 0, 0, 0, 0, 0, 5, 128, 128, 128, 5, 0x11, 0x90, 0x56, 0xe5, 0, 6, 128, 128, 128, 1,
            2,
        ],
    );
    let start = positions(&audio, b"esds")[0] - 8;
    resize(
        &mut audio,
        &[
            b"moov", b"trak", b"mdia", b"minf", b"stbl", b"stsd", b"mp4a",
        ],
        15,
    );
    audio.splice(start..start + 39, esds);
    let edit = atom(b"edts", &words(b"elst", &[0, 1, 0, 48_000, 1 << 16]));
    let start = positions(&audio, b"mdia")[0] - 8;
    resize(&mut audio, &[b"moov", b"trak"], edit.len() as u32);
    audio.splice(start..start, edit);
    let (mut mux, out) = init(&fixtures::init(true), &audio)?;
    let pos = positions(&out, b"esds")[0];
    assert_eq!(&out[pos + 9..pos + 11], &[0, 2]);
    assert_eq!(numbers(&out, b"elst", 12), [48_000]);
    mux.restore([Some(90_000), Some(96_000)]);
    mux.finish()?;
    mux.restore([Some(1920), Some(1024)]);
    assert!(mux.finish().is_err());
    Ok(())
}

#[test]
fn requires_idr_only_at_the_start_of_the_video_track() -> Result<()> {
    let video = fixtures::init(true);
    let audio = fixtures::init(false);
    let (mut mux, _) = init(&video, &audio)?;
    let mut first = fixtures::fragment(true, 0);
    first[112] = 0x41;
    assert!(
        mux.fragment(true, 1, &first).is_err(),
        "first access unit lacks IDR"
    );
    mux.fragment(true, 1, &fixtures::fragment(true, 0))?;
    let mut predicted = fixtures::fragment(true, 1);
    predicted[112] = 0x41;
    mux.fragment(true, 2, &predicted)?;
    Ok(())
}

#[test]
fn refuses_empty_audio_access_unit() -> Result<()> {
    let (mut mux, _) = init(&fixtures::init(true), &fixtures::init(false))?;
    let mut silent = fixtures::fragment(false, 0);
    silent[108..].fill(0);
    assert!(
        mux.fragment(false, 1, &silent).is_err(),
        "empty AAC access unit"
    );
    Ok(())
}

#[test]
fn refuses_different_aac_sample_rates() {
    let mut bad = fixtures::init(false);
    change(&mut bad, b"mp4a", 24, 44100u32 << 16);
    assert!(
        validate_init(&bad, false).is_err(),
        "different AAC sample rates"
    );
}

#[test]
fn refuses_avc_profile_inconsistent_with_sps() {
    let mut bad = fixtures::init(true);
    change(&mut bad, b"avcC", 0, 0x01000000);
    assert!(
        validate_init(&bad, true).is_err(),
        "AVC profile disagrees with SPS"
    );
}

#[test]
fn ignores_stale_indexes_but_honors_large_box_headers() -> Result<()> {
    let mut init_video = fixtures::init(true);
    let p = positions(&init_video, b"moov")[0];
    let size = (init_video.len() - p + 16) as u64;
    init_video[p - 8..p - 4].copy_from_slice(&1u32.to_be_bytes());
    init_video.splice(p..p, size.to_be_bytes());
    let (mut mux, _) = init(&init_video, &fixtures::init(false))?;
    let mut frag = fixtures::fragment(true, 0);
    let p = positions(&frag, b"mdat")[0];
    frag[p - 8..p - 4].copy_from_slice(&1u32.to_be_bytes());
    frag.splice(p..p, 40u64.to_be_bytes());
    change(&mut frag, b"trun", 8, 116);
    mux.fragment(true, 1, &frag)?;
    init_video[32..40].copy_from_slice(&u64::MAX.to_be_bytes());
    assert!(validate_init(&init_video, true).is_err());
    Ok(())
}

#[test]
fn rejects_edits_that_remove_both_tracks_from_the_entire_movie() -> Result<()> {
    let trim = |video| {
        let mut data = fixtures::init(video);
        let skip = if video { 90_000 } else { 48_000 };
        let edit = atom(
            b"edts",
            &fixtures::words(b"elst", &[0, 1, 0, skip, 1 << 16]),
        );
        let start = positions(&data, b"mdia")[0] - 8;
        resize(&mut data, &[b"moov", b"trak"], edit.len() as u32);
        data.splice(start..start, edit);
        data
    };
    let (mut mux, _) = init(&trim(true), &trim(false))?;
    mux.fragment(true, 1, &fixtures::fragment(true, 0))?;
    mux.fragment(false, 2, &fixtures::fragment(false, 0))?;
    assert!(mux.finish().is_err());
    Ok(())
}

#[test]
fn rejects_unidentified_file_types() {
    let mut bad = fixtures::init(true);
    bad[8..24].fill(0);
    assert!(validate_init(&bad, true).is_err());
}

#[test]
fn remaps_v1_headers_without_changing_creation_times_or_media_clocks() -> Result<()> {
    let mut v = fixtures::init(true);
    for (tag, ancestors, field) in [
        (b"mvhd", &[b"moov", b"mvhd"][..], 16),
        (b"tkhd", &[b"moov", b"trak", b"tkhd"][..], 20),
        (b"mdhd", &[b"moov", b"trak", b"mdia", b"mdhd"][..], 16),
    ] {
        resize(&mut v, ancestors, 12);
        let p = positions(&v, tag)[0];
        v[p] = 1;
        v.splice(p + field..p + field, [0; 4]);
        v.splice(p + 4..p + 4, 0x100000001u64.to_be_bytes());
    }
    let (_, header) = init(&v, &fixtures::init(false))?;
    assert_eq!(numbers(&header, b"mvhd", 108), [3]);
    assert_eq!(numbers(&header, b"tkhd", 20)[0], 1);
    assert_eq!(numbers(&header, b"mdhd", 20)[0], 90_000);
    assert_eq!(numbers(&header, b"mdhd", 4)[0], 1);
    Ok(())
}

#[test]
fn standalone_dash_rejects_wrong_tracks_and_replayed_or_damaged_ranges() -> Result<()> {
    for video in [true, false] {
        let single = validate_init(&fixtures::init(video), video)?;
        let first = fixtures::fragment(video, 0);
        let second = fixtures::fragment(video, 1);
        let end = single.fragment(None, 1, &first)?;
        assert_eq!(end, if video { 1920 } else { 1024 });
        assert!(single.fragment(None, 0, &first).is_err());
        assert!(single.fragment(None, 2, &second).is_err());
        assert!(single.fragment(Some(end), 2, &first).is_err());
        let mut malformed = second.clone();
        change(&mut malformed, b"tfhd", 4, 13);
        assert!(single.fragment(Some(end), 2, &malformed).is_err());
        let mut malformed = second.clone();
        change(&mut malformed, b"trun", 8, 107);
        assert!(single.fragment(Some(end), 2, &malformed).is_err());
        let resumed = validate_init(&fixtures::init(video), video)?;
        let end = resumed.fragment(Some(end), 2, &second)?;
        assert_eq!(end, if video { 3840 } else { 2048 });
        assert!(resumed.finish(None).is_err());
        resumed.finish(Some(end))?;
    }
    Ok(())
}

#[test]
fn scales_movie_durations_exactly_without_touching_media_timestamps() -> Result<()> {
    let video = fixtures::init(true);
    let mut audio = fixtures::init(false);
    change(&mut audio, b"mvhd", 12, 48_000);
    change(&mut audio, b"mvhd", 16, 96_000);
    change(&mut audio, b"tkhd", 20, 96_000);
    let edit = atom(
        b"edts",
        &fixtures::words(
            b"elst",
            &[0, 2, 4_800, u32::MAX, 1 << 16, 91_200, 1_024, 1 << 16],
        ),
    );
    let p = positions(&audio, b"mdia")[0] - 8;
    resize(&mut audio, &[b"moov", b"trak"], edit.len() as u32);
    audio.splice(p..p, edit);
    let (_, out) = init(&video, &audio)?;
    assert_eq!(numbers(&out, b"mvhd", 12), [1_000]);
    assert_eq!(numbers(&out, b"mvhd", 16), [2_000]);
    assert_eq!(numbers(&out, b"tkhd", 20), [0, 2_000]);
    assert_eq!(numbers(&out, b"elst", 8), [100]);
    assert_eq!(numbers(&out, b"elst", 20), [1_900]);
    assert_eq!(numbers(&out, b"elst", 24), [1_024]);
    assert_eq!(numbers(&out, b"mdhd", 12), [90_000, 48_000]);
    for (tag, offset, n) in [
        (b"mvhd", 16, 96_001),
        (b"tkhd", 20, 96_001),
        (b"elst", 8, 4_801),
    ] {
        let mut bad = audio.clone();
        change(&mut bad, tag, offset, n);
        assert!(init(&video, &bad).is_err());
    }
    let mut overflow = fixtures::init(false);
    change(&mut overflow, b"mvhd", 12, 1);
    change(&mut overflow, b"tkhd", 20, u32::MAX - 1);
    assert!(init(&video, &overflow).is_err());
    Ok(())
}
