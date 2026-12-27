use bytes::Bytes;
use sha2::{Digest, Sha256};

use super::*;
use crate::testutil::{Reply, Server, serve};

fn payload(n: usize) -> Bytes {
    (0..n).map(|i| (i * 31 + i / 251) as u8).collect::<Vec<_>>().into()
}

fn opts(url: String, dir: &tempfile::TempDir, concurrency: usize) -> Options {
    Options { url, output: dir.path().join("out.bin"), concurrency, ..Default::default() }
}

async fn go(o: &Options) -> Outcome {
    run(&CancellationToken::new(), o).await
}

async fn file_server(body: &Bytes) -> Server {
    let b = body.clone();
    serve(move |r| Reply::file(&r, &b)).await
}

#[tokio::test]
async fn downloads_single_and_chunked_with_checksum() {
    let body = payload(3_000_001);
    let srv = file_server(&body).await;
    for conc in [1, 4, 50] {
        let t = tempfile::tempdir().unwrap();
        let o = Options { sha256: hex::encode(Sha256::digest(&body)).to_uppercase(), ..opts(srv.url("/f"), &t, conc) };
        let out = go(&o).await;
        out.result.unwrap();
        assert_eq!(out.bytes_done, body.len() as i64);
        assert!(fs::read(&o.output).unwrap() == body);
        assert_eq!(fs::read_dir(t.path()).unwrap().count(), 1, "the sidecar is gone");
    }
}

#[tokio::test]
async fn checksum_mismatch_deletes_the_file() {
    let srv = file_server(&payload(100)).await;
    let t = tempfile::tempdir().unwrap();
    let o = Options { sha256: "0".repeat(64), ..opts(srv.url("/"), &t, 1) };
    let out = go(&o).await;
    assert!(out.result.unwrap_err().to_string().contains("sha256 mismatch"));
    assert_eq!(out.bytes_done, 0);
    assert!(!o.output.exists());
}

#[tokio::test]
async fn waits_on_the_global_limiter() {
    let body = payload(3_000_000);
    let srv = file_server(&body).await;
    let t = tempfile::tempdir().unwrap();
    let o = Options { global_limiter: Some(Limiter::shared(1000)), ..opts(srv.url("/"), &t, 1) };
    let cancel = CancellationToken::new();
    let r = tokio::time::timeout(Duration::from_millis(400), run(&cancel, &o)).await;
    assert!(r.is_err(), "3 MB at 1 kB/s finished at once");
}

/// Claims range support, then answers ranged requests with everything:
/// each chunk used to write a whole copy at its own offset.
#[tokio::test]
async fn falls_back_when_the_server_ignores_range() {
    let body = payload(100_000);
    let b = body.clone();
    let srv = serve(move |r| {
        let rep = Reply::ok(if r.method == "HEAD" { Bytes::new() } else { b.clone() }).with("Accept-Ranges", "bytes");
        if r.method == "HEAD" { rep.with("Content-Length", b.len()) } else { rep }
    })
    .await;
    let t = tempfile::tempdir().unwrap();
    let o = opts(srv.url("/"), &t, 4);
    go(&o).await.result.unwrap();
    assert!(fs::read(&o.output).unwrap() == body);
    assert!(!sidecar_path(&o.output).exists());
}

/// Bytes past the requested window (here deliberately wrong ones) must
/// not land in the next chunk.
#[tokio::test]
async fn overlong_replies_stay_in_their_chunk() {
    let body = payload(40_000);
    let b = body.clone();
    let srv = serve(move |r| {
        let mut rep = Reply::file(&r, &b);
        if rep.status == 206 {
            rep.body = [&rep.body[..], &[0xff; 512]].concat().into();
        }
        rep
    })
    .await;
    let t = tempfile::tempdir().unwrap();
    let o = opts(srv.url("/"), &t, 4);
    go(&o).await.result.unwrap();
    assert!(fs::read(&o.output).unwrap() == body);
}

#[tokio::test]
async fn a_truncated_sidecar_starts_over() {
    let body = payload(20_000);
    let srv = file_server(&body).await;
    let t = tempfile::tempdir().unwrap();
    let o = opts(srv.url("/"), &t, 4);
    fs::write(sidecar_path(&o.output), r#"{"URL":"x","Total":10,"Chun"#).unwrap();
    go(&o).await.result.unwrap();
    assert!(fs::read(&o.output).unwrap() == body);
}

/// A sidecar in the Go releases' format resumes: only what's missing is
/// requested.
#[tokio::test]
async fn resumes_from_a_sidecar() {
    let body = payload(1000);
    let ranges = Arc::new(Mutex::new(vec![]));
    let (b, seen) = (body.clone(), ranges.clone());
    let srv = serve(move |r| {
        if !r.header("range").is_empty() {
            seen.lock().unwrap().push(r.header("range").to_string());
        }
        Reply::file(&r, &b)
    })
    .await;
    let t = tempfile::tempdir().unwrap();
    let o = opts(srv.url("/f"), &t, 2);
    let mut partial = vec![0; 1000];
    partial[..500].copy_from_slice(&body[..500]);
    partial[500..600].copy_from_slice(&body[500..600]);
    fs::write(&o.output, partial).unwrap();
    let sc = format!(
        r#"{{"URL":"{}","Total":1000,"Chunks":[{{"Start":0,"End":500,"Done":500}},{{"Start":500,"End":1000,"Done":100}}]}}"#,
        o.url
    );
    fs::write(sidecar_path(&o.output), sc).unwrap();
    go(&o).await.result.unwrap();
    assert!(fs::read(&o.output).unwrap() == body);
    assert_eq!(*ranges.lock().unwrap(), ["bytes=600-999"]);
}

#[tokio::test]
async fn resumes_a_single_stream_and_trims_leftovers() {
    let body = payload(1000);
    let srv = file_server(&body).await;
    let t = tempfile::tempdir().unwrap();
    let o = Options { start_offset: 300, ..opts(srv.url("/"), &t, 1) };
    let mut have = body[..300].to_vec();
    have.extend([9; 2000]);
    fs::write(&o.output, have).unwrap();
    let out = go(&o).await;
    out.result.unwrap();
    assert_eq!(out.bytes_done, 1000);
    assert!(fs::read(&o.output).unwrap() == body);
    // Resuming a finished file is a no-op, not an error.
    let done = Options { start_offset: 1000, ..o };
    go(&done).await.result.unwrap();
}

#[tokio::test]
async fn cancel_keeps_progress() {
    let body = payload(2_000_000);
    let srv = file_server(&body).await;
    for conc in [1, 4] {
        let t = tempfile::tempdir().unwrap();
        let mut o = Options { limiter: Limiter::per_job(400_000), ..opts(srv.url("/"), &t, conc) };
        let cancel = CancellationToken::new();
        let c = cancel.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(900)).await;
            c.cancel();
        });
        let out = run(&cancel, &o).await;
        assert!(crate::canceled::is_canceled(&out.result.unwrap_err()));
        assert!(out.bytes_done > 0 && out.bytes_done < body.len() as i64, "{}", out.bytes_done);
        o.limiter = None;
        o.start_offset = out.bytes_done;
        go(&o).await.result.unwrap();
        assert!(fs::read(&o.output).unwrap() == body);
    }
}

#[tokio::test]
async fn every_request_carries_the_jobs_headers() {
    let body = payload(100_000);
    let b = body.clone();
    let srv = serve(move |r| {
        if r.header("authorization") != "Bearer tok" || r.header("cookie") != "session=abc" {
            return Reply::status(403);
        }
        if r.path == "/login" { Reply::status(302).with("Location", "/f") } else { Reply::file(&r, &b) }
    })
    .await;
    let h = HeaderSet::build(&["Authorization: Bearer tok".into(), "Cookie: session=abc".into()], "").unwrap();
    let t = tempfile::tempdir().unwrap();
    let mut o = opts(srv.url("/login"), &t, 4);
    assert!(go(&o).await.result.unwrap_err().to_string().contains("403 Forbidden"));
    o.headers = Some(Arc::new(h));
    go(&o).await.result.unwrap();
    assert!(fs::read(&o.output).unwrap() == body);
}

/// Throughput against loopback: `cargo test --release bench -- --ignored --nocapture`.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "a benchmark"]
async fn bench_download() {
    let body = payload(256 << 20);
    let srv = file_server(&body).await;
    for conc in [1, 4] {
        let t = tempfile::tempdir().unwrap();
        let start = Instant::now();
        go(&opts(srv.url("/"), &t, conc)).await.result.unwrap();
        println!("connections={conc}: {:.0} MB/s", 256.0 / start.elapsed().as_secs_f64());
    }
}
