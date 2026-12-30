//! Whole jobs against a local server.

use axum::Router;
use axum::body::{Body, Bytes};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use axum::routing::get;
use futures::{StreamExt, stream};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;
use tokio::sync::watch;

use super::*;
use crate::models::{Config, DownloadEntry};
use mangogreen_extractor::{
    Codec, Context, ExtractError, Extractor, Format, MediaInfo, Request, page as html,
};

/// An engine with its own folders and a server that the test defines.
struct Bench {
    root: PathBuf,
    state: AppState,
    base: String,
}

impl Bench {
    async fn new(router: Router) -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let root = std::env::temp_dir().join(format!(
            "mangogreen-test-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(root.join("state")).unwrap();
        let state = AppState::new(Config {
            host: String::new(),
            port: 0,
            download_dir: root.join("out"),
            download_dir_fixed: false,
            host_download_dir: None,
            state_dir: root.join("state"),
            cors_allowed_origins: String::new(),
            password: Default::default(),
            firefox_allowed: true,
            max_concurrent_downloads: 3,
            hls_concurrency: 4,
        });
        // Also reachable as 127.0.0.2.
        let listener = tokio::net::TcpListener::bind("0.0.0.0:0").await.unwrap();
        let base = format!("http://127.0.0.1:{}", listener.local_addr().unwrap().port());
        tokio::spawn(async move { axum::serve(listener, router).await });
        Self { root, state, base }
    }

    /// Queues the path like `/add` does and returns the job and its switches.
    async fn start(&self, path: &str) -> (tokio::task::JoinHandle<()>, JobControl) {
        let url = format!("{}{path}", self.base);
        let entry: DownloadEntry = serde_json::from_value(serde_json::json!({
            "id": url, "title": "", "url": url, "quality": "best", "download_type": "video",
            "format": "any", "status": "preparing", "timestamp": 0,
        }))
        .unwrap();
        let (control, signals) = job_control();
        self.state
            .store
            .write()
            .await
            .queue
            .insert(url.clone(), entry);
        let shared = JobControl {
            cancel: control.cancel.clone(),
            pause: control.pause.clone(),
        };
        self.state
            .store
            .write()
            .await
            .jobs
            .insert(url.clone(), shared);
        let req = request(&url);
        let job = tokio::spawn(run_download_job(self.state.clone(), url, req, signals));
        (job, control)
    }

    async fn run(&self, path: &str) -> DownloadEntry {
        let (job, _cancel) = self.start(path).await;
        job.await.unwrap();
        let store = self.state.store.read().await;
        store.done[&format!("{}{path}", self.base)].clone()
    }

    async fn cancel(&self, path: &str, control: &JobControl) {
        let mut store = self.state.store.write().await;
        control.cancel.send(true).unwrap();
        store.queue.remove(&format!("{}{path}", self.base));
    }

    fn outputs(&self) -> Vec<String> {
        names(&self.root.join("out"))
    }

    fn assert_no_temporary_files(&self) {
        assert_eq!(names(&self.root.join("state/tmp")), Vec::<String>::new());
        assert!(self.outputs().iter().all(|n| !n.ends_with(".part")));
    }
}

fn request(url: &str) -> AddRequest {
    serde_json::from_value(serde_json::json!({ "url": url })).unwrap()
}

impl Drop for Bench {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

fn names(dir: &std::path::Path) -> Vec<String> {
    let entries = std::fs::read_dir(dir).into_iter().flatten().flatten();
    entries
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect()
}

fn media() -> Vec<u8> {
    (0..200_000u32).map(|i| (i * 7 % 251) as u8).collect()
}

/// A body that announces everything but breaks off after `sent` bytes.
fn broken_body(data: &[u8], sent: usize) -> Response {
    let part = Bytes::copy_from_slice(&data[..sent]);
    // The pause lets the data arrive before the connection breaks.
    let body = stream::iter([Ok(part)]).chain(stream::once(async {
        tokio::time::sleep(Duration::from_millis(100)).await;
        Err(std::io::Error::other("cut"))
    }));
    Response::builder()
        .header("content-length", data.len())
        .header("etag", "\"v1\"")
        .body(Body::from_stream(body))
        .unwrap()
}

#[tokio::test]
async fn a_broken_download_resumes_where_it_stopped() {
    let ranges = Arc::new(std::sync::Mutex::new(Vec::new()));
    let seen = Arc::clone(&ranges);
    let handler = move |headers: HeaderMap| {
        let header = |name: &str| headers.get(name).map(|v| v.to_str().unwrap().to_string());
        let range = header("range");
        seen.lock()
            .unwrap()
            .push((range.clone(), header("if-range")));
        let data = media();
        async move {
            let Some(range) = range else {
                return broken_body(&data, 60_000);
            };
            let from: usize = range[6..range.len() - 1].parse().unwrap();
            Response::builder()
                .status(StatusCode::PARTIAL_CONTENT)
                .header(
                    "content-range",
                    format!("bytes {from}-{}/{}", data.len() - 1, data.len()),
                )
                .body(Body::from(data[from..].to_vec()))
                .unwrap()
        }
    };
    let bench = Bench::new(Router::new().route("/clip.mp4", get(handler))).await;

    let entry = bench.run("/clip.mp4").await;
    assert_eq!(entry.status, "finished", "{:?}", entry.error);
    assert_eq!(entry.filename.as_deref(), Some("clip.mp4"));
    assert_eq!(
        std::fs::read(bench.root.join("out/clip.mp4")).unwrap(),
        media()
    );
    assert_eq!(
        *ranges.lock().unwrap(),
        [
            (None, None),
            (Some("bytes=60000-".into()), Some("\"v1\"".into()))
        ]
    );
    bench.assert_no_temporary_files();
}

#[tokio::test]
async fn a_server_without_ranges_is_read_from_the_start_again() {
    let calls = Arc::new(AtomicUsize::new(0));
    let handler = move || {
        let first = calls.fetch_add(1, Ordering::Relaxed) == 0;
        async move {
            if first {
                broken_body(&media(), 60_000)
            } else {
                Response::new(Body::from(media()))
            }
        }
    };
    let bench = Bench::new(Router::new().route("/clip.mp4", get(handler))).await;
    let entry = bench.run("/clip.mp4").await;
    assert_eq!(entry.status, "finished", "{:?}", entry.error);
    assert_eq!(
        std::fs::read(bench.root.join("out/clip.mp4")).unwrap(),
        media()
    );
}

/// Answers with the given statuses in turn, then with a small file.
fn flaky(statuses: &'static [u16]) -> (Router, Arc<AtomicUsize>) {
    let calls = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&calls);
    let handler = move || {
        let call = counter.fetch_add(1, Ordering::Relaxed);
        let status = statuses.get(call).copied().unwrap_or(200);
        async move { (StatusCode::from_u16(status).unwrap(), "data") }
    };
    (Router::new().route("/clip.mp4", get(handler)), calls)
}

#[tokio::test]
async fn only_temporary_errors_are_retried() {
    let (router, calls) = flaky(&[503, 429]);
    let entry = Bench::new(router).await.run("/clip.mp4").await;
    assert_eq!(entry.status, "finished", "{:?}", entry.error);
    assert_eq!(calls.load(Ordering::Relaxed), 3);

    let (router, calls) = flaky(&[404]);
    let entry = Bench::new(router).await.run("/clip.mp4").await;
    assert_eq!(entry.status, "error");
    assert!(entry.error.unwrap().contains("HTTP 404"));
    assert_eq!(calls.load(Ordering::Relaxed), 1);
}

#[tokio::test]
async fn web_pages_are_not_saved() {
    let page = || async { axum::response::Html("<html></html>") };
    let expired = || async { axum::response::Html("<video src=/other.mp4></video>") };
    let router = Router::new()
        .route("/watch", get(page))
        .route("/clip.mp4", get(expired))
        .route("/other.mp4", get(|| async { media() }));
    let mut bench = Bench::new(router).await;
    let web_page = Some(DownloadError::WebPage.to_string());
    assert_eq!(bench.run("/watch").await.error, web_page);
    let port = bench.base.rsplit_once(':').unwrap().1.to_string();
    let by_ip = std::mem::replace(&mut bench.base, format!("http://localhost:{port}"));
    assert_eq!(bench.run("/watch").await.error, web_page);

    bench.base = by_ip;
    bench.state.public_web = Web::unrestricted();
    assert_eq!(bench.run("/watch").await.error, web_page);
    // The file is gone. Whatever else the server shows instead is not what was asked for.
    assert_eq!(bench.run("/clip.mp4").await.error, web_page);
    assert!(bench.outputs().is_empty());
}

#[tokio::test]
async fn only_local_streams_are_free_of_the_guard() {
    let router = Router::new().route("/clip.mp4", get(|| async { media() }));
    let mut bench = Bench::new(router).await;
    assert_eq!(bench.run("/clip.mp4").await.status, "finished");
    // The guard now takes the server for one on the internet, and local access always fails.
    bench.state.public_web = Web::unrestricted();
    bench.state.web = Web::public_only();
    assert_eq!(bench.run("/clip.mp4").await.status, "finished");
}

#[tokio::test]
async fn a_video_in_an_unknown_page_is_saved() {
    let page = || async {
        axum::response::Html("<title>Clip: 1</title><video><source src='/v/1'></video>")
    };
    let video = |headers: HeaderMap| async move {
        let referer = headers.get("referer").map(|v| v.to_str().unwrap());
        assert!(referer.unwrap().ends_with("/story"));
        media()
    };
    let router = Router::new()
        .route("/story", get(page))
        .route("/v/1", get(video));
    let mut bench = Bench::new(router).await;
    bench.state.public_web = Web::unrestricted();
    let entry = bench.run("/story").await;
    assert_eq!(entry.status, "finished", "{:?}", entry.error);
    assert_eq!(bench.outputs(), ["Clip 1.mp4"]);
}

#[tokio::test]
async fn a_page_with_only_sound_becomes_an_audio_file() {
    let page = || async { axum::response::Html("<title>Song</title><audio src='/song.mp3'>") };
    let router = Router::new()
        .route("/story", get(page))
        .route("/song.mp3", get(|| async { media() }));
    let mut bench = Bench::new(router).await;
    bench.state.public_web = Web::unrestricted();
    let entry = bench.run("/story").await;
    assert_eq!(entry.status, "finished", "{:?}", entry.error);
    assert_eq!(bench.outputs(), ["Song.mp3"]);
}

#[tokio::test]
async fn sound_does_not_replace_a_broken_video() {
    let page = || async {
        axum::response::Html(
            "<title>Movie</title><video src='/gone.m3u8'></video><audio src='/ding.mp3'></audio>",
        )
    };
    let router = Router::new()
        .route("/story", get(page))
        .route("/ding.mp3", get(|| async { media() }));
    let mut bench = Bench::new(router).await;
    bench.state.public_web = Web::unrestricted();
    assert_eq!(bench.run("/story").await.status, "error");
    assert!(bench.outputs().is_empty());
}

#[tokio::test]
async fn endless_pages_are_given_up() {
    let endless = || async {
        let zeros =
            stream::repeat_with(|| Ok::<_, std::io::Error>(Bytes::from(vec![b' '; 1 << 20])));
        let body = Body::from_stream(zeros);
        Response::builder()
            .header("content-type", "text/html")
            .body(body)
            .unwrap()
    };
    let mut bench = Bench::new(Router::new().route("/story", get(endless))).await;
    bench.state.public_web = Web::unrestricted();
    let error = bench.run("/story").await.error.unwrap();
    assert!(error.contains("너무 큽니다"), "{error}");
}

/// Sends some data and then nothing more.
async fn stalling() -> Response {
    let head = stream::iter([Ok::<_, std::io::Error>(Bytes::from(media()))]);
    Response::new(Body::from_stream(head.chain(stream::pending())))
}

async fn until(what: &str, mut ready: impl FnMut() -> bool) {
    for _ in 0..200 {
        if ready() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("timed out waiting for {what}");
}

#[tokio::test]
async fn cancelling_removes_temporary_files() {
    let playlist = "#EXTM3U\n#EXTINF:1,\nfast.ts\n#EXTINF:1,\nslow.ts\n#EXT-X-ENDLIST\n";
    let router = Router::new()
        .route("/clip.mp4", get(stalling))
        .route("/index.m3u8", get(move || async move { playlist }))
        .route("/fast.ts", get(|| async { "segment" }))
        .route("/slow.ts", get(stalling));
    let bench = Bench::new(router).await;

    let (job, cancel) = bench.start("/clip.mp4").await;
    until("the part file", || !bench.outputs().is_empty()).await;
    bench.cancel("/clip.mp4", &cancel).await;
    job.await.unwrap();
    assert!(bench.outputs().is_empty());

    let (job, cancel) = bench.start("/index.m3u8").await;
    let tmp = bench.root.join("state/tmp");
    until("a segment", || {
        names(&tmp)
            .iter()
            .any(|job| !names(&tmp.join(job)).is_empty())
    })
    .await;
    bench.cancel("/index.m3u8", &cancel).await;
    // Adding the URL again at once must not be undone by the cancelled job.
    let (again, cancel_again) = bench.start("/index.m3u8").await;
    job.await.unwrap();
    assert_eq!(bench.state.store.read().await.queue.len(), 1);
    bench.cancel("/index.m3u8", &cancel_again).await;
    again.await.unwrap();
    bench.assert_no_temporary_files();
    assert!(bench.state.store.read().await.done.is_empty());
}

#[tokio::test]
async fn a_failed_segment_removes_temporary_files() {
    let playlist = "#EXTM3U\n#EXTINF:1,\nfast.ts\n#EXTINF:1,\ngone.ts\n#EXT-X-ENDLIST\n";
    let router = Router::new()
        .route("/index.m3u8", get(move || async move { playlist }))
        .route("/fast.ts", get(|| async { "segment" }));
    let bench = Bench::new(router).await;
    let entry = bench.run("/index.m3u8").await;
    assert!(entry.error.unwrap().contains("HTTP 404"));
    bench.assert_no_temporary_files();
}

#[tokio::test]
async fn unusable_playlists_are_reported() {
    let live = "#EXTM3U\n#EXTINF:1,\n1.ts\n";
    let drm = "#EXTM3U\n#EXT-X-KEY:METHOD=SAMPLE-AES,URI=\"k\"\n#EXTINF:1,\n1.ts\n#EXT-X-ENDLIST\n";
    let router = Router::new()
        .route("/live.m3u8", get(move || async move { live }))
        .route("/drm.m3u8", get(move || async move { drm }));
    let bench = Bench::new(router).await;
    let error = bench.run("/live.m3u8").await.error;
    assert_eq!(error, Some(DownloadError::LiveUnsupported.to_string()));
    let error = bench.run("/drm.m3u8").await.error;
    assert!(error.unwrap().contains("SAMPLE-AES"));
}

#[tokio::test]
async fn tracks_are_joined_from_byte_ranges_and_init_sections() {
    let master = "#EXTM3U\n#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"a\",DEFAULT=YES,URI=\"a.m3u8\"\n\
                  #EXT-X-STREAM-INF:BANDWIDTH=1,AUDIO=\"a\"\nv.m3u8\n";
    let video = "#EXTM3U\n#EXT-X-MAP:URI=\"all\",BYTERANGE=\"2@0\"\n\
                 #EXTINF:1,\n#EXT-X-BYTERANGE:3@2\nall\n#EXTINF:1,\n#EXT-X-BYTERANGE:4\nall\n\
                 #EXT-X-ENDLIST\n";
    let audio = "#EXTM3U\n#EXTINF:1,\nall\n#EXT-X-ENDLIST\n";
    // `all` ignores Range, as some servers do.
    let router = Router::new()
        .route("/m.m3u8", get(move || async move { master }))
        .route("/v.m3u8", get(move || async move { video }))
        .route("/a.m3u8", get(move || async move { audio }))
        .route("/all", get(|| async { "0123456789" }));
    let bench = Bench::new(router).await;
    let url = format!("{}/m.m3u8", bench.base);
    let gate = open_gate();
    let progress = Progress::new(&bench.state, &url, &gate);
    let workspace = Workspace::new(&bench.root.join("state"), &bench.root.join("out"));
    let session = Session::for_stream(
        bench.state.web.clone(),
        &request(&url),
        &url.parse().unwrap(),
    );
    let source = hls::Source {
        url: &url,
        quality: "best",
        audio_only: false,
    };
    let playlists = hls::load_playlists(&session, source).await.unwrap();
    let files = hls::download_tracks(progress, &session, playlists, 0, &workspace)
        .await
        .unwrap();
    assert_eq!(files.len(), 2);
    assert_eq!(std::fs::read(&files[0]).unwrap(), b"012345678");
    assert_eq!(std::fs::read(&files[1]).unwrap(), b"0123456789");
}

/// A website for tests: the page lists its video and sound address by address.
struct TestSite;

#[async_trait::async_trait]
impl Extractor for TestSite {
    fn matches(&self, url: &Url) -> bool {
        url.path().starts_with("/watch/")
    }

    async fn extract(
        &self,
        ctx: &Context<'_>,
        url: &Url,
    ) -> std::result::Result<MediaInfo, ExtractError> {
        let page = ctx.page(Request::get(url.clone())).await?;
        let find = |name| html::meta(&page.text, name);
        Ok(MediaInfo {
            title: find("title").ok_or_else(|| ExtractError::missing("title"))?,
            thumbnail: find("image"),
            formats: vec![Format {
                url: find("video").ok_or(ExtractError::LoginRequired)?,
                height: Some(720),
                headers: vec![("Referer".to_string(), url.to_string())],
                ..Format::default()
            }],
            ..MediaInfo::default()
        })
    }
}

fn find_test_site(url: &Url) -> Option<&'static dyn Extractor> {
    TestSite.matches(url).then_some(&TestSite)
}

/// What the servers saw: path, `Cookie` and `Referer`.
type Seen = Arc<std::sync::Mutex<Vec<(String, Option<String>, Option<String>)>>>;

/// A website whose media lies on another host and whose first address has already expired.
async fn website() -> (Bench, Seen) {
    let seen = Seen::default();
    let log = Arc::clone(&seen);
    let record = move |uri: axum::http::Uri, headers: &HeaderMap| {
        let header = |name: &str| headers.get(name).map(|v| v.to_str().unwrap().to_string());
        let entry = (uri.path().to_string(), header("cookie"), header("referer"));
        log.lock().unwrap().push(entry);
    };
    let visits = Arc::new(AtomicUsize::new(0));
    let page_record = record.clone();
    let page = move |uri: axum::http::Uri, headers: HeaderMap| {
        let port = headers["host"]
            .to_str()
            .unwrap()
            .rsplit_once(':')
            .unwrap()
            .1;
        let visit = visits.fetch_add(1, Ordering::Relaxed);
        let html = format!(
            "<meta name=title content='서울: 밤'><meta name=image content='https://i.example/1.jpg'>\
             <meta name=video content='http://localhost:{port}/media/{visit}'>"
        );
        page_record(uri, &headers);
        async move { axum::response::Html(html) }
    };
    let expired = record.clone();
    let members = record.clone();
    let router = Router::new()
        .route("/watch/1", get(page))
        .route(
            "/watch/private",
            get(|| async { axum::response::Html("<meta name=title content=x>") }),
        )
        .route(
            "/watch/moved",
            get(|headers: HeaderMap| async move {
                let host = headers["host"].to_str().unwrap();
                let port = host.rsplit_once(':').unwrap().1;
                let target = format!("http://127.0.0.2:{port}/watch/members?이름");
                let target = axum::http::HeaderValue::from_bytes(target.as_bytes()).unwrap();
                (StatusCode::FOUND, [("location", target)])
            }),
        )
        .route(
            "/watch/members",
            get(move |uri: axum::http::Uri, headers: HeaderMap| {
                members(uri, &headers);
                let port = headers["host"]
                    .to_str()
                    .unwrap()
                    .rsplit_once(':')
                    .unwrap()
                    .1;
                let video = match headers.get("cookie") {
                    Some(cookie) if cookie == "sid=firefox-secret" => {
                        format!("<meta name=video content='http://localhost:{port}/media/1'>")
                    }
                    _ => String::new(),
                };
                async move { axum::response::Html(format!("<meta name=title content=x>{video}")) }
            }),
        )
        .route(
            "/media/0",
            get(move |uri: axum::http::Uri, headers: HeaderMap| {
                expired(uri, &headers);
                async { StatusCode::FORBIDDEN }
            }),
        )
        .route(
            "/media/1",
            get(move |uri: axum::http::Uri, headers: HeaderMap| {
                record(uri, &headers);
                async { media() }
            }),
        );
    let mut bench = Bench::new(router).await;
    bench.state.find_site = find_test_site;
    (bench, seen)
}

#[tokio::test]
async fn a_page_address_is_extracted_and_downloaded() {
    let (mut bench, seen) = website().await;
    bench.state.public_web = Web::unrestricted();
    let engine = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let engine_url = format!("http://{}", engine.local_addr().unwrap());
    let router = crate::server::build_router(bench.state.clone());
    tokio::spawn(async move { axum::serve(engine, router).await });

    let page = format!("{}/watch/1", bench.base);
    let request = |origin: &str| {
        reqwest::Client::new()
            .post(format!("{engine_url}/add"))
            .header("origin", origin.to_string())
            .json(&serde_json::json!({
                "url": page,
                "ytdl_options_overrides": { "http_headers": { "Cookie": "sid=secret" } },
            }))
            .send()
    };
    let refused = request("https://evil.example").await.unwrap();
    assert_eq!(refused.status(), StatusCode::FORBIDDEN);
    assert!(bench.state.store.read().await.queue.is_empty());

    assert!(request(&engine_url).await.unwrap().status().is_success());
    let done = bench.root.join("state/rust_history.json");
    until("the history", || done.exists()).await;
    let history = std::fs::read_to_string(done).unwrap();
    assert!(!history.contains("secret") && !history.contains("/media/"));
    let entry = bench.state.store.read().await.done[&page].clone();
    assert_eq!(entry.status, "finished", "{:?}", entry.error);
    assert_eq!(entry.title, "서울 밤");
    assert_eq!(entry.filename.as_deref(), Some("서울 밤.mp4"));
    assert_eq!(entry.thumbnail.as_deref(), Some("https://i.example/1.jpg"));
    assert_eq!(
        std::fs::read(bench.root.join("out/서울 밤.mp4")).unwrap(),
        media()
    );
    bench.assert_no_temporary_files();

    let cookie = Some("sid=secret".to_string());
    let referer = Some(page);
    assert_eq!(
        *seen.lock().unwrap(),
        [
            ("/watch/1".to_string(), cookie.clone(), None),
            ("/media/0".to_string(), None, referer.clone()),
            ("/watch/1".to_string(), cookie, None),
            ("/media/1".to_string(), None, referer),
        ]
    );
}

#[tokio::test]
async fn firefox_cookies_are_used_only_when_allowed_and_needed() {
    static READS: AtomicUsize = AtomicUsize::new(0);
    let (mut bench, seen) = website().await;
    bench.state.public_web = Web::unrestricted();
    bench.state.firefox_cookies = |page| {
        READS.fetch_add(1, Ordering::Relaxed);
        Ok(firefox::tests::jar(page.host_str().unwrap()))
    };
    let allow = async |allowed| bench.state.settings.write().await.firefox_cookies = allowed;

    // Off by default.
    let error = bench.run("/watch/members").await.error.unwrap();
    assert!(!error.contains("Firefox"), "{error}");
    allow(true).await;
    assert_eq!(bench.run("/watch/1").await.status, "finished");
    assert_eq!(READS.load(Ordering::Relaxed), 0);

    seen.lock().unwrap().clear();
    let entry = bench.run("/watch/members").await;
    assert_eq!(entry.status, "finished", "{:?}", entry.error);
    assert_eq!(READS.load(Ordering::Relaxed), 1);
    let requests = seen.lock().unwrap().clone();
    let cookies: Vec<_> = requests.iter().map(|r| (&*r.0, r.1.as_deref())).collect();
    assert_eq!(
        cookies,
        [
            ("/watch/members", None),
            ("/watch/members", Some("sid=firefox-secret")),
            // Another host.
            ("/media/1", None),
        ]
    );
    let history = std::fs::read_to_string(bench.root.join("state/rust_history.json")).unwrap();
    assert!(!history.contains("secret"));

    // The page moves to another host, whose cookies are in Firefox too.
    bench.state.firefox_cookies = |_| Ok(firefox::tests::jar("127.0.0.2"));
    let entry = bench.run("/watch/moved").await;
    assert_eq!(entry.status, "finished", "{:?}", entry.error);
    // The one that has none.
    seen.lock().unwrap().clear();
    bench.state.firefox_cookies = |_| Ok(firefox::tests::jar("127.0.0.1"));
    let error = bench.run("/watch/moved").await.error.unwrap();
    assert!(error.contains("로그인으로도"), "{error}");
    assert!(seen.lock().unwrap().iter().all(|r| r.1.is_none()));

    let error = bench.run("/watch/private").await.error.unwrap();
    assert!(error.contains("로그인으로도"), "{error}");
    bench.state.firefox_cookies = |_| Err(firefox::CookieError::NoProfile);
    let error = bench.run("/watch/private").await.error.unwrap();
    assert!(error.contains("프로필"), "{error}");
}

#[tokio::test]
async fn extraction_errors_are_explained() {
    let (mut bench, seen) = website().await;
    let error = bench.run("/watch/1").await.error.unwrap();
    assert!(error.contains("내부망"), "{error}");
    assert!(seen.lock().unwrap().is_empty());

    bench.state.public_web = Web::unrestricted();
    let error = bench.run("/watch/private").await.error.unwrap();
    assert!(error.contains("로그인"), "{error}");
    let error = bench.run("/watch/gone").await.error.unwrap();
    assert!(error.contains("찾을 수 없습니다"), "{error}");
}

#[tokio::test]
async fn separate_video_and_sound_become_two_files() {
    let playlist = "#EXTM3U\n#EXTINF:1,\nseg\n#EXT-X-ENDLIST\n";
    let router = Router::new()
        .route("/v.mp4", get(|| async { "video" }))
        .route("/a.m3u8", get(move || async move { playlist }))
        .route("/seg", get(|| async { "sound" }));
    let bench = Bench::new(router).await;
    let format = |name: &str, video, audio| Format {
        url: format!("{}/{name}", bench.base),
        protocol: if name.ends_with("m3u8") {
            mangogreen_extractor::Protocol::Hls
        } else {
            mangogreen_extractor::Protocol::Http
        },
        video,
        audio,
        ..Format::default()
    };
    let video = format("v.mp4", Codec::Unknown, Codec::None);
    let audio = format("a.m3u8", Codec::None, Codec::Unknown);
    let choice = select::Choice {
        main: &video,
        audio: Some(&audio),
    };
    let workspace = Workspace::new(&bench.root.join("state"), &bench.root.join("out"));
    let session = Session::for_stream(
        bench.state.web.clone(),
        &request(&bench.base),
        &bench.base.parse().unwrap(),
    );
    let gate = open_gate();
    let progress = Progress::new(&bench.state, "", &gate);
    let files = site::fetch_tracks(progress, &session, &choice, false, &workspace)
        .await
        .unwrap();
    let files: Vec<_> = files.iter().map(|f| std::fs::read(f).unwrap()).collect();
    assert_eq!(files, [b"video", b"sound"]);
}

#[test]
fn only_videos_have_their_sound_taken_out() {
    let video = |url: &str, content_type| is_video(&Url::parse(url).unwrap(), content_type);
    assert!(video("https://a.example/clip.mp4?x=1", ""));
    assert!(video("https://a.example/get", "video/mp4"));
    assert!(!video("https://a.example/song.m4a", "video/mp4"));
    assert!(!video("https://a.example/get", "audio/mpeg"));
    assert!(!video("https://a.example/get", "application/octet-stream"));
}

/// For parts of a job that are tested alone. The gate stays open after its sender is gone.
fn open_gate() -> watch::Receiver<Gate> {
    let (_, gate) = watch::channel(Gate::opened());
    gate
}

async fn pause(bench: &Bench, path: &str, paused: bool) -> StatusCode {
    use tower::ServiceExt;
    let action = if paused { "/pause" } else { "/resume" };
    let body = serde_json::json!({ "id": format!("{}{path}", bench.base) });
    let request = axum::http::Request::post(action)
        .header("host", "127.0.0.1")
        .header("content-type", "application/json")
        .body(Body::from(body.to_string()))
        .unwrap();
    let app = crate::server::build_router(bench.state.clone());
    app.oneshot(request).await.unwrap().status()
}

async fn queued(bench: &Bench, path: &str) -> DownloadEntry {
    bench.state.store.read().await.queue[&format!("{}{path}", bench.base)].clone()
}

#[tokio::test]
async fn a_paused_playlist_stops_and_continues_with_the_missing_segments() {
    let calls = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&calls);
    let segment = move || {
        counter.fetch_add(1, Ordering::Relaxed);
        async {
            tokio::time::sleep(Duration::from_millis(30)).await;
            // Not a video, so the job ends with an ffmpeg error after the last segment.
            "data"
        }
    };
    let playlist = || async {
        let segments: String = (0..40).map(|i| format!("#EXTINF:1,\n{i}.ts\n")).collect();
        format!("#EXTM3U\n{segments}#EXT-X-ENDLIST\n")
    };
    let router = Router::new()
        .route("/index.m3u8", get(playlist))
        .route("/{name}", get(segment));
    let bench = Bench::new(router).await;
    let path = "/index.m3u8";
    let (job, _control) = bench.start(path).await;
    while calls.load(Ordering::Relaxed) < 8 {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    assert_eq!(pause(&bench, path, true).await, StatusCode::OK);
    tokio::time::sleep(Duration::from_millis(200)).await;
    let stopped = calls.load(Ordering::Relaxed);
    assert!(stopped < 40, "{stopped}");
    let entry = queued(&bench, path).await;
    assert_eq!((entry.status.as_str(), entry.speed), (PAUSED, None));
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(calls.load(Ordering::Relaxed), stopped);

    assert_eq!(pause(&bench, path, false).await, StatusCode::OK);
    job.await.unwrap();
    // Every segment was asked for once.
    assert_eq!(calls.load(Ordering::Relaxed), 40);
    bench.assert_no_temporary_files();
}

#[tokio::test]
async fn a_paused_file_continues_and_gives_its_place_to_others() {
    let slow = || async {
        let data = media();
        let length = data.len();
        let chunks: Vec<_> = data.chunks(10_000).map(Bytes::copy_from_slice).collect();
        let body = stream::iter(chunks).then(|chunk| async {
            tokio::time::sleep(Duration::from_millis(20)).await;
            Ok::<_, std::io::Error>(chunk)
        });
        Response::builder()
            .header("content-length", length)
            .body(Body::from_stream(body))
            .unwrap()
    };
    let router = Router::new()
        .route("/slow.mp4", get(slow))
        .route("/next.mp4", get(|| async { "data" }));
    let bench = Bench::new(router).await;
    bench.state.limiter.set_max(1);
    let (job, _control) = bench.start("/slow.mp4").await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(pause(&bench, "/slow.mp4", true).await, StatusCode::OK);

    // The only place is free now.
    let next = tokio::time::timeout(Duration::from_secs(5), bench.run("/next.mp4"));
    assert_eq!(next.await.unwrap().status, "finished");
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(!job.is_finished());
    assert_eq!(queued(&bench, "/slow.mp4").await.status, PAUSED);

    assert_eq!(pause(&bench, "/slow.mp4", false).await, StatusCode::OK);
    job.await.unwrap();
    let saved = std::fs::read(bench.root.join("out/slow.mp4")).unwrap();
    assert_eq!(saved, media());
    assert_eq!(
        pause(&bench, "/slow.mp4", true).await,
        StatusCode::NOT_FOUND
    );
}

#[tokio::test]
async fn a_paused_download_can_be_cancelled() {
    let endless = || async {
        let body = stream::repeat_with(|| Ok::<_, std::io::Error>(Bytes::from_static(&[0; 1000])))
            .then(|chunk| async {
                tokio::time::sleep(Duration::from_millis(5)).await;
                chunk
            });
        Response::new(Body::from_stream(body))
    };
    let bench = Bench::new(Router::new().route("/clip.mp4", get(endless))).await;
    let (job, control) = bench.start("/clip.mp4").await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(pause(&bench, "/clip.mp4", true).await, StatusCode::OK);
    bench.cancel("/clip.mp4", &control).await;
    job.await.unwrap();
    bench.assert_no_temporary_files();
}

#[tokio::test]
async fn the_speed_limit_holds_for_files_and_segments() {
    let playlist = "#EXTM3U\n#EXTINF:1,\na.ts\n#EXTINF:1,\nb.ts\n#EXT-X-ENDLIST\n";
    let router = Router::new()
        .route("/index.m3u8", get(move || async move { playlist }))
        .route("/{name}", get(|| async { media() }));
    let bench = Bench::new(router).await;
    bench.state.throttle.set(400);
    // 195 KB, and twice as much in segments that are fetched at the same time.
    for (path, seconds) in [("/clip.mp4", 0.45), ("/index.m3u8", 0.9)] {
        let start = std::time::Instant::now();
        bench.run(path).await;
        let taken = start.elapsed().as_secs_f64();
        assert!(taken > seconds, "{path}: {taken}");
    }
}
