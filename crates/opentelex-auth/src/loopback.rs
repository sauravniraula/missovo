//! The browser's way back: a tiny HTTP server that waits for one redirect.

use std::sync::Arc;
use std::time::Duration;

use opentelex_core::{Error, Result};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc;
use tokio::task::JoinSet;
use tokio::time::timeout;
use url::Url;

const MAX_REQUEST: usize = 16 * 1024;
const MAX_CONNECTIONS: usize = 32;

/// Returns the authorization code. Requests without our `state` get an error
/// page and are otherwise ignored, so another page or program on this computer
/// can neither finish nor cancel the sign-in. Dropping the future closes the
/// port.
pub async fn wait(listener: TcpListener, state: &str, provider: &'static str) -> Result<String> {
    let state: Arc<str> = state.into();
    let (tx, mut rx) = mpsc::channel(1);
    // Browsers open spare connections that never send anything, so each one
    // gets its own task.
    let mut connections = JoinSet::new();
    loop {
        tokio::select! {
            Some(outcome) = rx.recv() => return outcome,
            accepted = listener.accept() => match accepted {
                Ok((stream, _)) if connections.len() < MAX_CONNECTIONS => {
                    let (state, tx) = (state.clone(), tx.clone());
                    connections.spawn(async move {
                        let work = serve(stream, &state, provider);
                        if let Ok(Some(outcome)) = timeout(Duration::from_secs(10), work).await {
                            let _ = tx.send(outcome).await;
                        }
                    });
                }
                Ok(_) => {}
                Err(_) => tokio::time::sleep(Duration::from_millis(100)).await,
            },
            Some(_) = connections.join_next() => {}
        }
    }
}

async fn serve(mut stream: TcpStream, state: &str, provider: &str) -> Option<Result<String>> {
    let head = read_head(&mut stream).await?;
    let (status, title, text, outcome) = match redirect(&head, state) {
        Redirect::Code(code) => (
            "200 OK",
            "Almost done",
            "You can close this page and go back to Opentelex.",
            Some(Ok(code)),
        ),
        Redirect::Refused(reason) => (
            "200 OK",
            "Not signed in",
            "You can close this page. Go back to Opentelex to try again.",
            Some(Err(refused(&reason, provider))),
        ),
        Redirect::Stranger => (
            "400 Bad Request",
            "This link is not valid",
            "Go back to Opentelex and start signing in again.",
            None,
        ),
        Redirect::NotFound => ("404 Not Found", "Not found", "", None),
    };
    let page = format!(
        "<!doctype html><html lang=\"en\"><meta charset=\"utf-8\"><title>Opentelex</title>\
         <style>body{{font:16px/1.5 system-ui,sans-serif;margin:20vh auto;max-width:28rem;\
         padding:0 1rem;text-align:center;color-scheme:light dark}}</style>\
         <h1>{title}</h1><p>{text}</p></html>"
    );
    let response = format!(
        "HTTP/1.1 {status}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\n\
         Cache-Control: no-store\r\nReferrer-Policy: no-referrer\r\n\
         Content-Security-Policy: default-src 'none'; style-src 'unsafe-inline'\r\n\
         Connection: close\r\n\r\n{page}",
        page.len()
    );
    // The sign-in counts even if the browser has already gone away.
    let _ = stream.write_all(response.as_bytes()).await;
    let _ = stream.shutdown().await;
    outcome
}

async fn read_head(stream: &mut TcpStream) -> Option<String> {
    let mut head = Vec::new();
    let mut chunk = [0; 2048];
    while !head.windows(4).any(|w| w == b"\r\n\r\n") {
        let n = stream.read(&mut chunk).await.ok()?;
        if n == 0 || head.len() + n > MAX_REQUEST {
            return None;
        }
        head.extend_from_slice(&chunk[..n]);
    }
    String::from_utf8(head).ok()
}

enum Redirect {
    Code(String),
    Refused(String),
    Stranger,
    NotFound,
}

fn redirect(head: &str, state: &str) -> Redirect {
    let mut request = head.split_whitespace();
    let (Some("GET"), Some(target)) = (request.next(), request.next()) else {
        return Redirect::NotFound;
    };
    let Ok(url) = Url::parse("http://localhost").and_then(|base| base.join(target)) else {
        return Redirect::NotFound;
    };
    if url.path() != "/" {
        return Redirect::NotFound;
    }
    let value = |name: &str| {
        url.query_pairs()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.into_owned())
            .filter(|value| !value.is_empty())
    };
    if value("state").as_deref() != Some(state) {
        return Redirect::Stranger;
    }
    match (value("error"), value("code")) {
        (Some(error), _) => Redirect::Refused(error),
        (None, Some(code)) => Redirect::Code(code),
        (None, None) => Redirect::Stranger,
    }
}

fn refused(reason: &str, provider: &str) -> Error {
    Error::Auth(match reason {
        "access_denied" => format!("access to your {provider} mail was not allowed."),
        "admin_policy_enforced" | "org_internal" => {
            format!("your {provider} administrator does not allow this app.")
        }
        other => format!(
            "{provider} answered \"{}\".",
            crate::oauth::plain_code(other)
        ),
    })
}
