//! The one-shot loopback listener that receives Google's redirect.
//!
//! Listens on `127.0.0.1` (never all interfaces) on a port chosen by the OS,
//! answers exactly one valid redirect, and ignores everything else (favicon
//! requests, requests with a wrong `state`).

use reqwest::Url;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

use super::AuthError;

const MAX_REQUEST_BYTES: usize = 8 * 1024;

pub(crate) struct Loopback {
    listener: TcpListener,
    redirect_uri: String,
}

/// What the browser brought back.
#[derive(Debug, PartialEq, Eq)]
enum Callback {
    Code(String),
    Denied,
    Error(String),
}

impl Loopback {
    pub async fn bind() -> Result<Self, AuthError> {
        let listener = TcpListener::bind(("127.0.0.1", 0))
            .await
            .map_err(|error| AuthError::Protocol(format!("cannot listen for the sign-in redirect: {error}")))?;
        let port = listener
            .local_addr()
            .map_err(|error| AuthError::Protocol(error.to_string()))?
            .port();
        Ok(Self { listener, redirect_uri: format!("http://127.0.0.1:{port}") })
    }

    pub fn redirect_uri(&self) -> &str {
        &self.redirect_uri
    }

    /// Waits for the redirect carrying `expected_state` and returns its code.
    pub async fn wait_for_code(self, expected_state: &str) -> Result<String, AuthError> {
        loop {
            let (mut stream, _) = self
                .listener
                .accept()
                .await
                .map_err(|error| AuthError::Protocol(format!("sign-in redirect failed: {error}")))?;
            let Some(target) = read_request_target(&mut stream).await else {
                respond(&mut stream, "400 Bad Request", PAGE_IGNORED).await;
                continue;
            };
            match parse_callback(&target, expected_state) {
                Some(Callback::Code(code)) => {
                    respond(&mut stream, "200 OK", &page("Backpack is connected", "You can close this tab and return to Backpack.")).await;
                    return Ok(code);
                }
                Some(Callback::Denied) => {
                    respond(&mut stream, "200 OK", &page("Backpack was not connected", "You can close this tab and try again from Backpack.")).await;
                    return Err(AuthError::Denied);
                }
                Some(Callback::Error(reason)) => {
                    respond(&mut stream, "200 OK", &page("Backpack was not connected", "You can close this tab and try again from Backpack.")).await;
                    return Err(AuthError::Protocol(format!("Google returned an error: {reason}")));
                }
                None => respond(&mut stream, "404 Not Found", PAGE_IGNORED).await,
            }
        }
    }
}

/// Reads the request line and returns its target (`/?code=…`).
async fn read_request_target(stream: &mut TcpStream) -> Option<String> {
    let mut buffer = Vec::with_capacity(1024);
    let mut chunk = [0u8; 1024];
    while !buffer.windows(4).any(|w| w == b"\r\n\r\n") {
        let read = stream.read(&mut chunk).await.ok()?;
        if read == 0 || buffer.len() + read > MAX_REQUEST_BYTES {
            return None;
        }
        buffer.extend_from_slice(&chunk[..read]);
    }
    let head = std::str::from_utf8(&buffer).ok()?;
    let mut parts = head.lines().next()?.split(' ');
    match (parts.next(), parts.next()) {
        (Some("GET"), Some(target)) => Some(target.to_owned()),
        _ => None,
    }
}

/// `None` means "not our redirect": wrong path, missing or wrong state.
fn parse_callback(target: &str, expected_state: &str) -> Option<Callback> {
    let url = Url::parse(&format!("http://127.0.0.1{target}")).ok()?;
    if url.path() != "/" {
        return None;
    }
    let pairs: Vec<(String, String)> = url.query_pairs().into_owned().collect();
    let get = |key: &str| pairs.iter().find(|(k, _)| k == key).map(|(_, v)| v.as_str());
    if get("state")? != expected_state {
        return None;
    }
    match (get("code"), get("error")) {
        (Some(code), _) if !code.is_empty() => Some(Callback::Code(code.to_owned())),
        (_, Some("access_denied")) => Some(Callback::Denied),
        (_, Some(error)) => Some(Callback::Error(error.to_owned())),
        _ => None,
    }
}

async fn respond(stream: &mut TcpStream, status: &str, body: &str) {
    let response = format!(
        "HTTP/1.1 {status}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\n\
         Cache-Control: no-store\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    // The browser may already have gone; nothing useful to do about it.
    let _ = stream.write_all(response.as_bytes()).await;
    let _ = stream.shutdown().await;
}

/// A small page in Backpack's colours, shown in the browser after sign-in.
fn page(heading: &str, text: &str) -> String {
    format!(
        "<!doctype html><meta charset=utf-8><title>Backpack</title><style>body{{margin:0;height:100vh;         display:grid;place-items:center;background:#141413;color:#edebe6;font:15px/1.5 'Segoe UI Variable Text',         'Segoe UI',system-ui,sans-serif}}h1{{font-size:20px;font-weight:500;margin:0}}p{{color:#9a978f;         margin:6px 0 0}}</style><main><h1>{heading}</h1><p>{text}</p></main>"
    )
}

const PAGE_IGNORED: &str = "";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_only_the_matching_state() {
        assert_eq!(parse_callback("/?state=abc&code=4%2F0Ab", "abc"), Some(Callback::Code("4/0Ab".into())));
        assert_eq!(parse_callback("/?state=evil&code=x", "abc"), None);
        assert_eq!(parse_callback("/?code=x", "abc"), None);
        assert_eq!(parse_callback("/favicon.ico", "abc"), None);
    }

    #[test]
    fn recognises_a_declined_consent() {
        assert_eq!(parse_callback("/?state=abc&error=access_denied", "abc"), Some(Callback::Denied));
        assert_eq!(
            parse_callback("/?state=abc&error=invalid_scope", "abc"),
            Some(Callback::Error("invalid_scope".into()))
        );
    }

    #[tokio::test]
    async fn receives_a_redirect_over_tcp_and_ignores_strays() {
        let loopback = Loopback::bind().await.unwrap();
        let uri = loopback.redirect_uri().to_owned();
        assert!(uri.starts_with("http://127.0.0.1:"));
        let address = uri.trim_start_matches("http://").to_owned();

        let browser = tokio::spawn(async move {
            for target in ["/favicon.ico", "/?state=wrong&code=nope", "/?state=s1&code=good"] {
                let mut stream = TcpStream::connect(&address).await.unwrap();
                stream
                    .write_all(format!("GET {target} HTTP/1.1\r\nHost: x\r\n\r\n").as_bytes())
                    .await
                    .unwrap();
                let mut reply = String::new();
                stream.read_to_string(&mut reply).await.unwrap();
            }
        });

        assert_eq!(loopback.wait_for_code("s1").await.unwrap(), "good");
        browser.await.unwrap();
    }
}
