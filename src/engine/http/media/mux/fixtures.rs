//! In-memory fMP4 test streams. Each fragment carries one 64x64 gray IDR
//! (16 intra-DC macroblocks, no residual) or one stereo AAC-LC silence frame.
//! Both sources deliberately use track 7 and different media clocks.
pub(super) fn atom(tag: &[u8; 4], body: &[u8]) -> Vec<u8> {
    [&((8 + body.len()) as u32).to_be_bytes()[..], tag, body].concat()
}

pub(super) fn words(tag: &[u8; 4], values: &[u32]) -> Vec<u8> {
    atom(
        tag,
        &values
            .iter()
            .flat_map(|n| n.to_be_bytes())
            .collect::<Vec<_>>(),
    )
}

fn description(video: bool) -> Vec<u8> {
    let mut entry = vec![0; if video { 78 } else { 28 }];
    entry[7] = 1;
    if video {
        entry[24..28].copy_from_slice(&[0, 64, 0, 64]);
        entry[28..36].copy_from_slice(&[0, 72, 0, 0, 0, 72, 0, 0]);
        entry[41] = 1;
        entry[74..].copy_from_slice(&[0, 24, 255, 255]);
        let avcc = [
            1, 66, 192, 10, 255, 225, 0, 7, 103, 66, 192, 10, 218, 16, 153, 1, 0, 4, 104, 206, 60,
            128,
        ];
        entry.extend(atom(b"avcC", &avcc));
        atom(b"avc1", &entry)
    } else {
        entry[16..20].copy_from_slice(&[0, 2, 0, 16]);
        entry[24..26].copy_from_slice(&48_000u16.to_be_bytes());
        let esds = [
            0, 0, 0, 0, 3, 25, 0, 7, 0, 4, 17, 64, 21, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 5, 2, 0x11,
            0x90, 6, 1, 2,
        ];
        entry.extend(atom(b"esds", &esds));
        atom(b"mp4a", &entry)
    }
}

pub fn init(video: bool) -> Vec<u8> {
    let mut movie = [0; 25];
    movie[3] = 1000;
    movie[5] = 1 << 16;
    movie[6] = 1 << 24;
    movie[9] = 1 << 16;
    movie[13] = 1 << 16;
    movie[17] = 1 << 30;
    movie[24] = 8;
    let mut track = [0; 21];
    track[0] = 3;
    track[3] = 7;
    track[9] = if video { 0 } else { 1 << 24 };
    track[10..19].copy_from_slice(&movie[9..18]);
    if video {
        track[19..].fill(64 << 16);
    }
    let handler = if video { b"vide" } else { b"soun" };
    let mdhd = words(
        b"mdhd",
        &[0, 0, 0, if video { 90_000 } else { 48_000 }, 0, 0x55c40000],
    );
    let hdlr = atom(b"hdlr", &[&[0; 8][..], handler, &[0; 13]].concat());
    let kind = if video {
        words(b"vmhd", &[1, 0, 0])
    } else {
        words(b"smhd", &[0, 0])
    };
    let url = words(b"url ", &[1]);
    let one = &[0, 0, 0, 0, 0, 0, 0, 1][..];
    let dinf = atom(b"dinf", &atom(b"dref", &[one, &url].concat()));
    let stbl = atom(
        b"stbl",
        &[
            atom(b"stsd", &[one, &description(video)].concat()),
            words(b"stts", &[0, 0]),
            words(b"stsc", &[0, 0]),
            words(b"stsz", &[0, 0, 0]),
            words(b"stco", &[0, 0]),
        ]
        .concat(),
    );
    let minf = atom(b"minf", &[kind, dinf, stbl].concat());
    let mdia = atom(b"mdia", &[mdhd, hdlr, minf].concat());
    let trak = atom(b"trak", &[words(b"tkhd", &track), mdia].concat());
    let mvex = atom(b"mvex", &words(b"trex", &[0, 7, 1, 0, 0, 0]));
    let moov = atom(b"moov", &[words(b"mvhd", &movie), trak, mvex].concat());
    [atom(b"ftyp", b"iso6\x00\x00\x00\x01iso6mp41"), moov].concat()
}

pub fn fragment(video: bool, index: u32) -> Vec<u8> {
    let payload = if video {
        let mut idr = vec![0, 0, 0, 20, 0x65, 0xb8];
        // Alternate idr_pic_id. The two-bit shift also moves the stop bit.
        if index.is_multiple_of(2) {
            idr.push(0x4a);
            idr.resize(23, 0x27);
            idr.push(0x80);
        } else {
            idr.extend([0x22, 0x89]);
            idr.resize(23, 0xc9);
            idr.push(0xe0);
        }
        idr
    } else {
        vec![0x20, 0x64, 0, 1, 0x90, 0, 0x0e]
    };
    let duration = if video { 1920 } else { 1024 };
    let start = u64::from(index) * u64::from(duration);
    let tfhd = words(
        b"tfhd",
        &[0x20038, 7, duration, payload.len() as u32, 0x02000000],
    );
    let tfdt = words(b"tfdt", &[1 << 24, (start >> 32) as u32, start as u32]);
    let trun = words(b"trun", &[1, 1, 108]);
    let traf = atom(b"traf", &[tfhd, tfdt, trun].concat());
    let moof = atom(b"moof", &[words(b"mfhd", &[0, index + 1]), traf].concat());
    [moof, atom(b"mdat", &payload)].concat()
}
