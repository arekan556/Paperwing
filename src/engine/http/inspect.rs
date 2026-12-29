//! User-initiated public link preview, independent of the download queue.
//! A preview drops a normal file's stream after the headers or one requested byte.
//! Media choices only inspect bounded manifests, never segments or keys.
use super::{Network, files, media, network, transfer};
use crate::model::Submission;
use anyhow::{Context, Result, ensure};
use media::{manifest, plan};
use reqwest::{Client, Response, StatusCode, Url, header, redirect::Policy};
use std::time::Duration;
use tokio::sync::oneshot;

pub(crate) struct Info {
    pub host: String,
    pub name: Option<String>,
    pub size: Option<u64>,
    pub kind: String,
    pub support: Support,
}

pub(crate) enum Support {
    Single,
    NoValidator,
    Resume,
    Segments(usize),
}

pub(crate) struct Stream {
    pub source: String,
    pub resolution: Option<(u32, u32)>,
    pub bitrate: u64,
    pub audio: &'static str,
    pub language: Option<String>,
    pub subtitles: bool,
}

pub(crate) enum Preview {
    File(Info),
    Master(Vec<Stream>),
}

const MAX_URL: usize = 8192;

pub(super) fn acceptable(raw: &str) -> bool {
    raw.len() <= MAX_URL
        && raw
            .split_once("://")
            .is_some_and(|(s, _)| s.eq_ignore_ascii_case("http") || s.eq_ignore_ascii_case("https"))
        && !percent_encoding::percent_decode_str(raw).any(|b| b.is_ascii_control())
        && crate::bridge::allowed_link(raw, false)
}

pub(crate) fn input(raw: &str) -> Result<String> {
    let raw = raw.trim();
    ensure!(
        acceptable(crate::model::variant_origin(raw)),
        "请填写一条不含登录信息或令牌的公开 HTTP 或 HTTPS 链接"
    );
    let mut url = Url::parse(raw).context("下载地址无效")?;
    if media::matches(raw)
        && let Some(fragment) = url.fragment().filter(|f| f.starts_with("pf-v1="))
    {
        ensure!(
            crate::model::valid_variant_fragment(fragment),
            "媒体选项无效，请重新选择清晰度"
        );
    } else {
        url.set_fragment(None);
    }
    Ok(url.into())
}

fn public_client(net: &Network) -> Result<Client> {
    let (remote, _) = network::clients_from(net, || {
        transfer::client_builder()
            .read_timeout(Duration::from_secs(net.idle_timeout_s))
            .redirect(Policy::custom(|step| {
                if step.previous().len() > 5
                    || !transfer::allowed_redirect(step.previous().last(), step.url())
                    || !acceptable(step.url().as_str())
                {
                    return step.error("预览不支持此重定向");
                }
                step.follow()
            }))
    })
    .map_err(|_| anyhow::anyhow!("无法创建预览连接，请检查代理设置"))?;
    Ok(remote)
}

fn suggest(source: &str, disposition: Option<&str>) -> Option<String> {
    let request = Submission {
        source: source.to_owned(),
        directory: Default::default(),
        filename: None,
        paused: true,
        files: None,
    };
    files::planned_name(&request, disposition)
}

fn mime(response: &Response) -> String {
    let media = response
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default()
        .split(';')
        .next()
        .unwrap_or_default()
        .trim();
    if media.len() <= 96
        && media
            .split_once('/')
            .is_some_and(|(a, b)| !a.is_empty() && !b.is_empty() && !b.contains('/'))
        && media
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"/-+._".contains(&c))
    {
        media.to_ascii_lowercase()
    } else {
        "未提供".into()
    }
}

async fn file(client: &Client, url: Url) -> Result<Info> {
    let source = url.to_string();
    let mut response = transfer::range_probe(client, url).await?;
    let kind = mime(&response);
    ensure!(
        !matches!(
            kind.as_str(),
            "application/vnd.apple.mpegurl"
                | "application/x-mpegurl"
                | "audio/mpegurl"
                | "audio/x-mpegurl"
                | "application/dash+xml"
        ) && !media::matches(response.url().as_str()),
        "该地址返回媒体清单，请使用以 .m3u8 或 .mpd 结尾的公开链接"
    );
    let host = response.url().host_str().unwrap_or_default().to_owned();
    let disposition = response
        .headers()
        .get(header::CONTENT_DISPOSITION)
        .and_then(|v| std::str::from_utf8(v.as_bytes()).ok());
    let name = suggest(&source, disposition);
    let (size, support) = if response.status() == StatusCode::PARTIAL_CONTENT {
        let size = transfer::range(response.headers(), 0, 1)?;
        let reliable = transfer::validator(response.headers()).is_some();
        // A server can advertise an apparently valid 206 and then fail to
        // supply the requested byte, or send excess data in chunked mode.
        let mut count = 0;
        while let Some(chunk) = response.chunk().await.map_err(network::request_error)? {
            count += chunk.len();
            ensure!(count <= 1, "服务器返回的分段超出请求范围");
        }
        ensure!(count == 1, "服务器未返回完整的分段");
        (
            Some(size),
            if reliable {
                Support::Resume
            } else {
                Support::NoValidator
            },
        )
    } else {
        // A 200 is the entire body. Do not buffer or consume it for preview.
        (response.content_length(), Support::Single)
    };
    Ok(Info {
        host,
        name,
        size,
        kind,
        support,
    })
}

pub(super) fn track_description(s: &manifest::Variant) -> &'static str {
    let Some(codecs) = s.codecs.as_deref() else {
        return "音轨未标明";
    };
    let mut audio = false;
    let mut video = s.resolution.is_some();
    for codec in codecs.split(',') {
        let part = codec
            .trim()
            .split('.')
            .next()
            .unwrap_or_default()
            .to_ascii_lowercase();
        audio |= matches!(
            part.as_str(),
            "mp4a" | "aac" | "ac-3" | "ec-3" | "alac" | "opus" | "flac" | "ac-4" | "vorbis"
        );
        video |= matches!(
            part.as_str(),
            "avc1"
                | "avc3"
                | "av01"
                | "hev1"
                | "hvc1"
                | "dvhe"
                | "dvh1"
                | "vp09"
                | "vp9"
                | "vp8"
                | "mp4v"
        );
    }
    match (audio, video) {
        (true, true) => "含音轨",
        (true, false) => "音频",
        (false, true) => "可能无声",
        (false, false) => "音轨未标明",
    }
}

async fn inspect(source: &str, net: &Network) -> Result<Preview> {
    let url = Url::parse(&input(source)?)?;
    if !media::matches(url.as_str()) {
        let client = public_client(net)?;
        return file(&client, url).await.map(Preview::File);
    }
    match plan::preview(&url, net).await? {
        plan::Scan::Options(streams) => Ok(Preview::Master(streams)),
        plan::Scan::Ready(plan) => {
            let disposition = media::output_name(source, plan.clip.mp4)?;
            let kind = if plan.dash_video.is_some() {
                "DASH 点播 · MP4"
            } else if plan.clip.mp4 {
                "HLS 点播 · MP4"
            } else {
                "HLS 点播 · MPEG-TS"
            };
            Ok(Preview::File(Info {
                name: suggest(source, Some(&disposition)),
                // Interleaving changes the header and index sizes.
                size: if plan.audio.is_none() {
                    plan.source_size()
                } else {
                    None
                },
                kind: kind.into(),
                support: Support::Segments(plan.segments()),
                host: plan.host,
            }))
        }
    }
}

pub(crate) type ResponseChannel = oneshot::Receiver<Result<Preview>>;

/// Own the runtime on a short-lived worker. Dropping the UI's sender aborts
/// any response body or redirect chain instead of waiting for the deadline.
pub(crate) fn start(
    source: String,
    net: Network,
) -> Result<(oneshot::Sender<()>, ResponseChannel)> {
    let (cancel, cancelled) = oneshot::channel();
    let (answer, ready) = oneshot::channel();
    std::thread::Builder::new().name("pf-link-preview".into()).spawn(move||{
        let result=tokio::runtime::Builder::new_current_thread().enable_all().build()
            .context("无法启动网络预览").and_then(|rt|{
                let result=rt.block_on(async {
                    tokio::select!{
                        biased;
                        _=cancelled=>anyhow::bail!("已取消解析"),
                        result=tokio::time::timeout(Duration::from_secs(35),inspect(&source,&net))=>{
                            result.context("解析超时，请稍后重试")?
                        }
                    }
                });
                rt.shutdown_background();
                result
            });
        let _=answer.send(result);
    }).context("无法启动预览线程")?;
    Ok((cancel, ready))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::{TcpListener, TcpStream},
        time::timeout,
    };

    const SITE: &str = "http://preview.invalid";
    const VOD: &str = "#EXTM3U\n#EXTINF:1,\n#EXT-X-BYTERANGE:500@0\nwhole.ts\n#EXTINF:2,\n#EXT-X-BYTERANGE:400\nwhole.ts\n#EXT-X-ENDLIST\n";

    async fn local_proxy() -> (TcpListener, Network) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let network = Network {
            proxy: format!("http://{}", listener.local_addr().unwrap()),
            ..Network::default()
        };
        (listener, network)
    }

    async fn headers(listener: &TcpListener) -> (TcpStream, String) {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut data = Vec::new();
        while !data.ends_with(b"\r\n\r\n") {
            assert!(data.len() < 16384);
            data.push(socket.read_u8().await.unwrap());
        }
        let text = String::from_utf8(data).unwrap().to_ascii_lowercase();
        assert!(
            !text.contains("cookie:")
                && !text.contains("authorization:")
                && !text.contains("referer:")
        );
        (socket, text)
    }

    async fn sample(path: &str, response: &str) -> Result<Preview> {
        let (listener, net) = local_proxy().await;
        let source = format!("{SITE}/{path}");
        let mock = async {
            let (mut socket, text) = headers(&listener).await;
            let wire = source.split('#').next().unwrap();
            assert!(text.starts_with(&format!("get {wire} http/1.1\r\n")));
            assert_eq!(
                text.contains("range: bytes=0-0\r\n"),
                !media::matches(&source)
            );
            socket.write_all(response.as_bytes()).await.unwrap();
        };
        let (result, _) = timeout(Duration::from_secs(5), async {
            tokio::join!(inspect(&source, &net), mock)
        })
        .await
        .unwrap();
        result
    }

    #[test]
    fn accepts_one_public_link_without_login_fields() {
        assert_eq!(
            input("  https://example.org/download?a=1#go ").unwrap(),
            "https://example.org/download?a=1"
        );
        for s in [
            "http://127.0.0.1/a",
            "https://mail.local/files",
            "http://[::1]/a",
            "https://example.org/a%0D%0Aheader",
            "https://example.org/a?signature=SECRET",
            "https://example.org/a\nhttp://example.org/b",
            "https://user:pw@example.org/f",
            "ftp://example.org/",
            "file:///C:/source.torrent",
            "magnet:?xt=urn:btih:aa",
        ] {
            assert!(input(s).is_err());
        }
    }

    #[tokio::test]
    async fn one_byte_establishes_resume_only_with_a_validator() -> Result<()> {
        let response = "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes 0-0/4096000\r\nContent-Length: 1\r\nContent-Type: application/zip; charset=utf-8\r\nContent-Disposition: attachment; filename=\"../example.zip\"\r\nETag: \"strong\"\r\n\r\nX";
        let Preview::File(f) = sample("file", response).await? else {
            panic!()
        };
        assert_eq!(f.host, "preview.invalid");
        assert_eq!(f.name.as_deref(), Some("example.zip"));
        assert_eq!(f.size, Some(4096000));
        assert_eq!(f.kind, "application/zip");
        assert!(matches!(f.support, Support::Resume));
        let Preview::File(f) = sample("file", &response.replace("ETag: ", "ETag: W/")).await?
        else {
            panic!()
        };
        assert!(matches!(f.support, Support::NoValidator));
        Ok(())
    }

    #[tokio::test]
    async fn ignored_range_does_not_read_the_file_even_if_length_unknown() -> Result<()> {
        for length in [None, Some(536_870_912u64)] {
            let (listener, net) = local_proxy().await;
            let mock = async {
                let (mut socket, _) = headers(&listener).await;
                let len =
                    length.map_or(String::new(), |size| format!("Content-Length: {size}\r\n"));
                socket.write_all(format!("HTTP/1.1 200 OK\r\n{len}Connection: close\r\nAccept-Ranges: bytes\r\n\r\n").as_bytes()).await.unwrap();
                // Keep the stream open. The client must close without a body.
                let mut b = [0; 1];
                assert_eq!(socket.read(&mut b).await.unwrap_or(0), 0);
            };
            let source = format!("{SITE}/test.mp4?download=1");
            let (preview, _) = timeout(Duration::from_secs(5), async {
                tokio::join!(inspect(&source, &net), mock)
            })
            .await?;
            let Preview::File(f) = preview? else { panic!() };
            assert!(matches!(f.support, Support::Single));
            assert_eq!(f.name.as_deref(), Some("test.mp4"));
            assert_eq!(f.size, length);
        }
        Ok(())
    }

    #[tokio::test]
    async fn explicit_range_rejection_falls_back_without_reading_the_entire_body() -> Result<()> {
        let (listener, net) = local_proxy().await;
        let source = format!("{SITE}/empty.bin");
        let mock = async {
            let (mut first, request) = headers(&listener).await;
            assert!(request.contains("range: bytes=0-0\r\n"));
            first.write_all(b"HTTP/1.1 416 Range Not Satisfiable\r\nConnection: close\r\nContent-Range: bytes */0\r\nContent-Length: 0\r\n\r\n").await.unwrap();
            drop(first);
            let (mut second, request) = headers(&listener).await;
            assert!(request.starts_with(&format!("get {source} http/1.1\r\n")));
            assert!(!request.contains("range:"));
            second
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n")
                .await
                .unwrap();
        };
        let (preview, _) = timeout(Duration::from_secs(5), async {
            tokio::join!(inspect(&source, &net), mock)
        })
        .await?;
        let Preview::File(f) = preview? else { panic!() };
        assert!(matches!(f.support, Support::Single));
        assert_eq!(f.name.as_deref(), Some("empty.bin"));
        assert_eq!(f.size, Some(0));
        Ok(())
    }

    #[tokio::test]
    async fn malformed_or_excess_data_and_protected_redirects_are_rejected() {
        for answer in [
            "HTTP/1.1 401 Unauthorized\r\nContent-Length: 0\r\n\r\n",
            "HTTP/1.1 206 Partial Content\r\nContent-Length: 1\r\nContent-Range: bytes 1-1/20\r\n\r\na",
            "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes 0-0/10\r\n\r\nextra",
            "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes 0-0/10\r\n\r\n",
            "HTTP/1.1 200 OK\r\nContent-Encoding: gzip\r\n\r\n",
            "HTTP/1.1 302 Found\r\nLocation: http://127.0.0.1/private\r\nContent-Length: 0\r\n\r\n",
            "HTTP/1.1 302 Found\r\nLocation: http://public.invalid/f?token=SECRET\r\nContent-Length: 0\r\n\r\n",
        ] {
            let e = sample("test.bin?expire=hidden", answer)
                .await
                .err()
                .unwrap()
                .to_string();
            assert!(
                !e.contains("hidden") && !e.contains("SECRET") && !e.contains("preview.invalid")
            );
        }
    }

    #[tokio::test]
    async fn disallow_live_encrypted_corrupt_or_excess_hls() {
        for body in [
            VOD.replace("#EXT-X-ENDLIST", ""),
            VOD.replace("#EXTM3U", "#EXTM3U\n#EXT-X-KEY:METHOD=AES-128,URI=\"key\""),
            VOD.replace("#EXTM3U", "#EXTM3U\n#EXT-X-SESSION-KEY:METHOD=SAMPLE-AES"),
            VOD.replace("whole.ts", "https://cdn.invalid/media.ts?auth=private"),
            VOD.replace("whole.ts", "http://127.0.0.1/file.ts"),
            VOD.replace("#EXTINF:2,", "#EXT-X-DISCONTINUITY\n#EXTINF:2,"),
        ] {
            assert!(
                sample(
                    "master.m3u8",
                    &format!("HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n{body}")
                )
                .await
                .is_err()
            );
        }
        assert!(
            sample(
                "large.m3u8",
                "HTTP/1.1 200 OK\r\nContent-Length: 2097153\r\n\r\n"
            )
            .await
            .is_err()
        );
    }

    #[tokio::test]
    async fn previews_only_selected_manifests_with_precise_segment_counts() -> Result<()> {
        let master = "#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=250000,RESOLUTION=640x360,CODECS=\"avc1.abc\"\nlow.m3u8\n#EXT-X-STREAM-INF:BANDWIDTH=3000000,RESOLUTION=1920x1080,CODECS=\"avc1.abc,mp4a.40.2\"\nquality/movie.m3u8\n#EXT-X-STREAM-INF:BANDWIDTH=3500000,AUDIO=\"commentary\"\nexternal.m3u8\n#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"commentary\",URI=\"audio.m3u8\"\n#EXT-X-STREAM-INF:BANDWIDTH=7000000\nauth.m3u8?token=foo";
        let reply = |value: &str| {
            format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{value}",
                value.len()
            )
        };
        let Preview::Master(options) = sample("index.m3u8", &reply(master)).await? else {
            panic!()
        };
        assert_eq!(options.len(), 3);
        assert_eq!(options[0].audio, "合并音轨");
        assert_eq!(
            options[1].source,
            manifest::select(
                &Url::parse(&format!("{SITE}/index.m3u8"))?,
                master.as_bytes(),
                2
            )
        );
        assert_eq!(options[1].resolution, Some((1920, 1080)));
        assert_eq!(options[1].bitrate, 3000000);
        assert_eq!(options[1].audio, "含音轨");
        assert_eq!(options[2].audio, "可能无声");
        let Preview::File(file) = sample("quality/movie.m3u8", &reply(VOD)).await? else {
            panic!()
        };
        assert!(matches!(file.support, Support::Segments(2)));
        assert_eq!(file.name.as_deref(), Some("movie.ts"));
        assert_eq!(file.size, Some(900));
        Ok(())
    }

    #[tokio::test]
    async fn dropping_the_dialog_cancels_a_pending_request() -> Result<()> {
        let (listener, net) = local_proxy().await;
        let (cancel, result) = start(format!("{SITE}/slow"), net)?;
        let (mut socket, _) = timeout(Duration::from_secs(5), headers(&listener)).await?;
        drop(cancel);
        let error = timeout(Duration::from_secs(3), result)
            .await??
            .err()
            .unwrap();
        assert_eq!(error.to_string(), "已取消解析");
        let mut buf = [0; 4];
        assert_eq!(
            timeout(Duration::from_secs(3), socket.read(&mut buf))
                .await?
                .unwrap_or(0),
            0
        );
        Ok(())
    }

    fn media_reply(body: &str) -> String {
        format!(
            "HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        )
    }

    #[tokio::test]
    async fn dash_preview_round_trips_an_exact_rendition_without_fetching_media() -> Result<()> {
        let body = r#"<MPD type="static" mediaPresentationDuration="PT4S">
            <Period>
              <AdaptationSet contentType="video" codecs="avc1.4D401F">
                <SegmentTemplate duration="2" initialization="$RepresentationID$.mp4" media="$RepresentationID$-$Number$.m4s"/>
                <Representation id="low" bandwidth="100000" width="640" height="360"/>
                <Representation id="high" bandwidth="500000" width="1280" height="720"/>
              </AdaptationSet>
              <AdaptationSet contentType="audio" codecs="mp4a.40.2" lang="ja">
                <SegmentTemplate duration="1" initialization="sound.mp4" media="sound-$Number$.m4s"/>
                <Representation id="main" bandwidth="64000"/>
              </AdaptationSet>
              <AdaptationSet contentType="text"><Representation mimeType="text/vtt"><BaseURL>captions.vtt</BaseURL></Representation></AdaptationSet>
            </Period></MPD>"#;
        let path = "movie.mpd?item=42";
        let Preview::Master(streams) = sample(path, &media_reply(body)).await? else {
            panic!()
        };
        assert_eq!(streams.len(), 2);
        assert_eq!(streams[0].resolution, Some((1280, 720)));
        let choice = &streams[1];
        assert_eq!(choice.resolution, Some((640, 360)));
        assert_eq!(choice.audio, "合并音轨");
        assert_eq!(choice.language.as_deref(), Some("ja"));
        assert!(choice.subtitles);
        let selected = choice.source.strip_prefix(&format!("{SITE}/")).unwrap();
        assert!(selected.starts_with("movie.mpd?item=42#pf-v1=1-"));
        let Preview::File(details) = sample(selected, &media_reply(body)).await? else {
            panic!()
        };
        assert_eq!(details.name.as_deref(), Some("movie.mp4"));
        assert!(matches!(details.support, Support::Segments(6)));
        assert!(details.kind.contains("DASH"));
        assert!(
            sample(selected, &media_reply(&body.replace("100000", "120000")))
                .await
                .is_err()
        );
        assert!(
            sample(path, &media_reply(&body.replace("static", "dynamic")))
                .await
                .is_err()
        );
        assert!(
            sample(
                path,
                &media_reply(&body.replace("sound.mp4", "https://other.invalid/init.mp4"))
            )
            .await
            .is_err()
        );
        Ok(())
    }

    #[tokio::test]
    async fn selected_hls_preview_only_reads_the_master_and_both_chosen_playlists() -> Result<()> {
        let master = "#EXTM3U\n#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"a\",NAME=\"English\",LANGUAGE=\"en\",DEFAULT=YES,URI=\"sound.m3u8\"\n#EXT-X-STREAM-INF:BANDWIDTH=3000000,AUDIO=\"a\"\nother.m3u8\n#EXT-X-STREAM-INF:BANDWIDTH=100000,AUDIO=\"a\"\nlow.m3u8\n";
        let media = "#EXTM3U\n#EXT-X-MAP:URI=\"init.mp4\"\n#EXTINF:1,\npart.m4s\n#EXT-X-ENDLIST\n";
        let Preview::Master(choices) = sample("master.m3u8", &media_reply(master)).await? else {
            panic!()
        };
        assert_eq!(choices.len(), 2);
        let selected = &choices[1];
        assert_eq!(selected.language.as_deref(), Some("en"));
        let (listener, net) = local_proxy().await;
        let mock = async {
            for (path, body) in [
                ("master.m3u8", master),
                ("low.m3u8", media),
                ("sound.m3u8", media),
            ] {
                let (mut socket, request) = headers(&listener).await;
                assert!(request.starts_with(&format!("get {SITE}/{path} http/1.1\r\n")));
                assert!(!request.contains("pf-v1=") && !request.contains("range:"));
                socket
                    .write_all(media_reply(body).as_bytes())
                    .await
                    .unwrap();
            }
        };
        let (result, _) = timeout(Duration::from_secs(5), async {
            tokio::join!(inspect(&selected.source, &net), mock)
        })
        .await?;
        let Preview::File(file) = result? else {
            panic!()
        };
        assert!(matches!(file.support, Support::Segments(2)));
        assert_eq!(file.name.as_deref(), Some("master.mp4"));
        Ok(())
    }
}
