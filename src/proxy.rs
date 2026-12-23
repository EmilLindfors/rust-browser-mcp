//! The one way out of the browser.
//!
//! Chrome is started with this as its proxy and with name lookups of its own
//! turned off, so every page, redirect, frame, worker and socket is held to
//! the site list here. agent-browser has an allowlist too, and it refuses to
//! run beside a persistent profile, which a signed-in person needs.

use std::{
    collections::BTreeSet,
    io,
    net::{Ipv4Addr, SocketAddr},
    sync::{Arc, Mutex},
    time::Duration,
};

use tokio::{
    io::{AsyncReadExt, AsyncWriteExt, copy_bidirectional},
    net::{TcpListener, TcpStream, lookup_host},
    time::timeout,
};
use url::Url;

use crate::sites::{Reach, Sites, is_public};

const MAX_HEAD: usize = 64 * 1024;
const HEAD_WAIT: Duration = Duration::from_secs(30);
const CONNECT_WAIT: Duration = Duration::from_secs(15);
/// Refused hosts kept for the next report. A page can ask for any number.
const MAX_REFUSED: usize = 20;

#[derive(Clone)]
pub struct Proxy {
    address: SocketAddr,
    sites: Arc<Sites>,
    refused: Arc<Mutex<BTreeSet<String>>>,
}

impl Proxy {
    /// Listen on a loopback port of the system's choosing.
    pub async fn start(sites: Sites) -> io::Result<Self> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
        let proxy = Self {
            address: listener.local_addr()?,
            sites: Arc::new(sites),
            refused: Arc::default(),
        };
        let serving = proxy.clone();
        tokio::spawn(async move {
            loop {
                match listener.accept().await {
                    Ok((client, _)) => {
                        let proxy = serving.clone();
                        tokio::spawn(async move {
                            if let Err(e) = proxy.serve(client).await {
                                tracing::debug!("proxy connection ended: {e}");
                            }
                        });
                    }
                    Err(e) => {
                        tracing::warn!("the proxy could not take a connection: {e}");
                        tokio::time::sleep(Duration::from_millis(100)).await;
                    }
                }
            }
        });
        Ok(proxy)
    }

    pub fn url(&self) -> String {
        format!("http://{}", self.address)
    }

    pub fn sites(&self) -> &Sites {
        &self.sites
    }

    /// The hosts refused since this was last asked.
    pub fn take_refused(&self) -> Vec<String> {
        let mut refused = self.refused.lock().expect("no holder panics");
        std::mem::take(&mut *refused).into_iter().collect()
    }

    fn refuse(&self, host: &str, port: u16) {
        let mut refused = self.refused.lock().expect("no holder panics");
        if refused.len() < MAX_REFUSED {
            refused.insert(match port {
                80 | 443 => host.to_string(),
                _ => format!("{host}:{port}"),
            });
        }
    }

    async fn serve(&self, mut client: TcpStream) -> io::Result<()> {
        let Ok(read) = timeout(HEAD_WAIT, read_head(&mut client)).await else {
            return Ok(());
        };
        let Some((bytes, head_len)) = read? else {
            return answer(&mut client, "400 Bad Request", "not a proxy request").await;
        };
        let Some(request) = Request::parse(&bytes[..head_len]) else {
            return answer(&mut client, "400 Bad Request", "not a proxy request").await;
        };
        let Some(reach) = self.sites.reach(&request.host, request.port) else {
            self.refuse(&request.host, request.port);
            let why = format!("{} is not on this browser's site list", request.host);
            return answer(&mut client, "403 Forbidden", &why).await;
        };
        let mut server = match self.connect(&request, reach).await {
            Ok(server) => server,
            Err(e) => {
                let why = format!("{} could not be reached: {e}", request.host);
                return answer(&mut client, "502 Bad Gateway", &why).await;
            }
        };
        match &request.forward {
            Some(head) => server.write_all(head).await?,
            None => {
                client
                    .write_all(b"HTTP/1.1 200 Connection established\r\n\r\n")
                    .await?;
            }
        }
        server.write_all(&bytes[head_len..]).await?;
        copy_bidirectional(&mut client, &mut server).await?;
        Ok(())
    }

    /// Look the host up and connect to an address it may lead to. The address
    /// checked is the address dialed, so a name that changes in between
    /// leads nowhere new.
    async fn connect(&self, request: &Request, reach: Reach) -> io::Result<TcpStream> {
        let host = request.host.trim_matches(['[', ']']);
        let mut last = io::Error::new(io::ErrorKind::NotFound, "it has no address");
        for address in lookup_host((host, request.port)).await? {
            if reach == Reach::Public && !is_public(address.ip()) {
                self.refuse(&request.host, request.port);
                last = io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "it leads to a private address, which only a site named in full may",
                );
                continue;
            }
            match timeout(CONNECT_WAIT, TcpStream::connect(address)).await {
                Ok(Ok(stream)) => return Ok(stream),
                Ok(Err(e)) => last = e,
                Err(_) => last = io::ErrorKind::TimedOut.into(),
            }
        }
        Err(last)
    }
}

/// Read up to the blank line after the headers. Gives what was read, which
/// can run past it, and where the head ends.
async fn read_head(client: &mut TcpStream) -> io::Result<Option<(Vec<u8>, usize)>> {
    let mut bytes = Vec::with_capacity(4096);
    loop {
        if client.read_buf(&mut bytes).await? == 0 {
            return Ok(None);
        }
        if let Some(at) = bytes.windows(4).position(|w| w == b"\r\n\r\n") {
            return Ok(Some((bytes, at + 4)));
        }
        if bytes.len() > MAX_HEAD {
            return Ok(None);
        }
    }
}

async fn answer(client: &mut TcpStream, status: &str, why: &str) -> io::Result<()> {
    let body = format!("{why}\n");
    let response = format!(
        "HTTP/1.1 {status}\r\nContent-Type: text/plain; charset=utf-8\r\n\
         Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    client.write_all(response.as_bytes()).await?;
    client.shutdown().await
}

#[derive(Debug)]
struct Request {
    host: String,
    port: u16,
    /// The head to send on, for a plain HTTP request. A tunnel has none.
    forward: Option<Vec<u8>>,
}

impl Request {
    fn parse(head: &[u8]) -> Option<Self> {
        let mut headers = [httparse::EMPTY_HEADER; 128];
        let mut request = httparse::Request::new(&mut headers);
        request.parse(head).ok()?.is_complete().then_some(())?;
        let (method, target) = (request.method?, request.path?);
        if method == "CONNECT" {
            let url = Url::parse(&format!("http://{target}/")).ok()?;
            return Some(Self {
                host: url.host_str()?.to_string(),
                // The parser drops a scheme's default port.
                port: url.port_or_known_default()?,
                forward: None,
            });
        }
        let url = Url::parse(target).ok().filter(|u| u.scheme() == "http")?;
        let host = url.host_str()?.to_string();
        let port = url.port_or_known_default()?;
        let path = &url[url::Position::BeforePath..url::Position::AfterQuery];
        // One request per connection: the next may be for another host, and
        // only the first is held to the list.
        let mut forward = format!("{method} {path} HTTP/1.1\r\nConnection: close\r\n").into_bytes();
        for header in request.headers.iter() {
            let hop = ["connection", "keep-alive", "host"]
                .iter()
                .any(|name| header.name.eq_ignore_ascii_case(name))
                || header.name.to_ascii_lowercase().starts_with("proxy-");
            if !hop {
                forward.extend_from_slice(header.name.as_bytes());
                forward.extend_from_slice(b": ");
                forward.extend_from_slice(header.value);
                forward.extend_from_slice(b"\r\n");
            }
        }
        // From the target that was checked, not from the header the client
        // sent: a server behind a shared address routes by it.
        let named = &url[url::Position::BeforeHost..url::Position::AfterPort];
        forward.extend_from_slice(format!("Host: {named}\r\n\r\n").as_bytes());
        Some(Self {
            host,
            port,
            forward: Some(forward),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn ask(proxy: &Proxy, request: &str) -> String {
        let mut stream = TcpStream::connect(proxy.address).await.unwrap();
        stream.write_all(request.as_bytes()).await.unwrap();
        let mut answer = String::new();
        stream.read_to_string(&mut answer).await.unwrap();
        answer
    }

    /// A server that answers one request with the head it was sent.
    async fn echo() -> u16 {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let (bytes, _) = read_head(&mut stream).await.unwrap().unwrap();
                stream
                    .write_all(b"HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n")
                    .await
                    .unwrap();
                stream.write_all(&bytes).await.unwrap();
            }
        });
        port
    }

    async fn proxy(sites: &[&str]) -> Proxy {
        let sites = sites.iter().map(|s| s.parse().unwrap()).collect();
        Proxy::start(Sites::new(sites)).await.unwrap()
    }

    #[tokio::test]
    async fn a_named_site_is_reached_and_any_other_is_refused_and_reported() {
        let port = echo().await;
        let proxy = proxy(&[&format!("127.0.0.1:{port}")]).await;
        let said = ask(
            &proxy,
            &format!(
                "GET http://127.0.0.1:{port}/a?b=1 HTTP/1.1\r\nHost: other.test\r\n\
                 Proxy-Authorization: secret\r\nCookie: k=v\r\n\r\n"
            ),
        )
        .await;
        assert!(said.contains("GET /a?b=1 HTTP/1.1"), "{said}");
        assert!(said.contains("Cookie: k=v"), "{said}");
        assert!(said.contains(&format!("Host: 127.0.0.1:{port}")), "{said}");
        assert!(
            !said.contains("other.test") && !said.contains("secret"),
            "{said}"
        );

        let said = ask(&proxy, "GET http://evil.test/ HTTP/1.1\r\n\r\n").await;
        assert!(said.starts_with("HTTP/1.1 403"), "{said}");
        let said = ask(&proxy, "CONNECT evil.test:8443 HTTP/1.1\r\n\r\n").await;
        assert!(said.starts_with("HTTP/1.1 403"), "{said}");
        assert_eq!(proxy.take_refused(), ["evil.test", "evil.test:8443"]);
        assert!(proxy.take_refused().is_empty());
    }

    #[tokio::test]
    async fn a_tunnel_carries_bytes_both_ways() {
        let port = echo().await;
        let proxy = proxy(&[&format!("localhost:{port}")]).await;
        let said = ask(
            &proxy,
            &format!("CONNECT localhost:{port} HTTP/1.1\r\n\r\nhello\r\n\r\n"),
        )
        .await;
        assert!(
            said.starts_with("HTTP/1.1 200 Connection established"),
            "{said}"
        );
        assert!(said.ends_with("hello\r\n\r\n"), "{said}");
    }

    #[tokio::test]
    async fn a_wildcard_does_not_reach_a_private_address() {
        let port = echo().await;
        let proxy = proxy(&[&format!("*:{port}")]).await;
        for host in ["localhost", "127.0.0.1", "[::ffff:127.0.0.1]"] {
            let said = ask(&proxy, &format!("CONNECT {host}:{port} HTTP/1.1\r\n\r\n")).await;
            assert!(said.starts_with("HTTP/1.1 502"), "{host}: {said}");
            assert!(said.contains("private address"), "{host}: {said}");
        }
    }

    #[tokio::test]
    async fn what_is_not_a_proxy_request_is_turned_away() {
        let proxy = proxy(&["*"]).await;
        for bad in [
            "GET / HTTP/1.1\r\n\r\n",
            "GET ftp://a.test/ HTTP/1.1\r\n\r\n",
        ] {
            assert!(ask(&proxy, bad).await.starts_with("HTTP/1.1 400"), "{bad}");
        }
    }
}
