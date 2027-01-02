//! A small HTTP server for the AI providers' tests.

use std::sync::{Arc, Mutex};

use tokio::io::{AsyncReadExt, AsyncWriteExt};

use crate::advice::AdviceContext;

/// A one-request-per-reply HTTP server answering each request with the next
/// of `replies` (status, JSON body). Returns its base URL.
pub async fn stub(replies: Vec<(u16, String)>) -> String {
    stub_recording(replies).await.0
}

/// [`stub`], also keeping each request as received.
pub async fn stub_recording(replies: Vec<(u16, String)>) -> (String, Arc<Mutex<Vec<String>>>) {
    let mut replies = replies.into_iter();
    serve(move |_| replies.next().unwrap_or((500, String::new()))).await
}

/// A server answering each request (as received) with what `reply` makes of
/// it. Its base URL and the requests so far.
pub async fn serve(
    mut reply: impl FnMut(&str) -> (u16, String) + Send + 'static,
) -> (String, Arc<Mutex<Vec<String>>>) {
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", l.local_addr().unwrap());
    let seen = Arc::new(Mutex::new(Vec::new()));
    let record = seen.clone();
    tokio::spawn(async move {
        loop {
            let (mut s, _) = l.accept().await.unwrap();
            let mut buf = vec![0u8; 1 << 20];
            let mut got = Vec::new();
            loop {
                let n = s.read(&mut buf).await.unwrap();
                got.extend_from_slice(&buf[..n]);
                let text = String::from_utf8_lossy(&got);
                if let Some(h) = text.find("\r\n\r\n") {
                    let len = text[..h]
                        .lines()
                        .find_map(|l| {
                            l.to_ascii_lowercase()
                                .strip_prefix("content-length: ")
                                .map(|v| v.trim().parse::<usize>().unwrap())
                        })
                        .unwrap_or(0);
                    if got.len() >= h + 4 + len {
                        break;
                    }
                }
                if n == 0 {
                    break;
                }
            }
            let got = String::from_utf8_lossy(&got).into_owned();
            let (status, body) = reply(&got);
            record.lock().unwrap().push(got);
            let resp = format!(
                "HTTP/1.1 {status} X\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len()
            );
            s.write_all(resp.as_bytes()).await.unwrap();
        }
    });
    (url, seen)
}

pub fn ctx() -> AdviceContext {
    AdviceContext {
        moment: "starting_settings",
        model: "Benchy".into(),
        parts: vec![],
        findings: vec![],
        material: None,
        printers: vec![],
        filament: None,
        recipe: Default::default(),
        recipe_notes: vec![],
        attempt: None,
        history: vec![],
    }
}
