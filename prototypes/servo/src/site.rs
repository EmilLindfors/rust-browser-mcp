//! A small web site that remembers what reached it.

use std::{
    io::{BufRead, BufReader, Read, Write},
    net::{TcpListener, TcpStream},
    sync::{Arc, Mutex},
};

const SHOP: &str = r##"<!doctype html><title>Shop</title><h1>Shop</h1>
<p><a href="/two">Second page</a> <a href="/two" target="_blank">New tab</a>
<form action="/order" method="post">
  <p><label>Quantity <input name="q" value="5"></label>
  <p><label>Password <input type="password" name="p"></label>
  <p><label>Size <select name="s"><option>Small<option>Large</select></label>
  <p><label><input type="checkbox" name="g"> Gift</label>
  <p><button>Place order</button>
</form>
<div style="height: 1500px"></div>
<button type="button" onclick="if (confirm('Delete all 3?')) fetch('/delete', {method: 'POST'})">Delete</button>
<script>console.log('hello')</script>"##;

#[derive(Clone)]
pub struct Site {
    pub port: u16,
    seen: Arc<Mutex<Vec<String>>>,
}

impl Site {
    /// Serve on a port of its own. `other` is the site its pages lead to.
    pub fn start(other: u16) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("a port");
        let site = Self {
            port: listener.local_addr().expect("an address").port(),
            seen: Arc::default(),
        };
        let serving = site.clone();
        std::thread::spawn(move || {
            for client in listener.incoming().flatten() {
                let site = serving.clone();
                std::thread::spawn(move || site.answer(client, other));
            }
        });
        site
    }

    pub fn url(&self, path: &str) -> String {
        format!("http://127.0.0.1:{}{path}", self.port)
    }

    pub fn seen(&self) -> Vec<String> {
        self.seen.lock().expect("no holder panics").clone()
    }

    pub fn count(&self, what: &str) -> usize {
        self.seen().iter().filter(|s| s.starts_with(what)).count()
    }

    fn answer(&self, client: TcpStream, other: u16) -> Option<()> {
        let mut reader = BufReader::new(client.try_clone().ok()?);
        let mut first = String::new();
        reader.read_line(&mut first).ok()?;
        let (mut length, mut cookie) = (0, String::from("nobody"));
        loop {
            let mut line = String::new();
            reader.read_line(&mut line).ok()?;
            let Some((name, value)) = line.split_once(':') else {
                break;
            };
            match name.to_ascii_lowercase().as_str() {
                "content-length" => length = value.trim().parse().ok()?,
                "cookie" => cookie = value.trim().to_string(),
                _ => {}
            }
        }
        let mut body = vec![0; length];
        reader.read_exact(&mut body).ok()?;
        let mut words = first.split_whitespace();
        let (method, path) = (words.next()?, words.next()?);
        if path != "/favicon.ico" {
            let body = String::from_utf8_lossy(&body);
            let seen = format!("{method} {path} {body}");
            self.seen.lock().ok()?.push(seen.trim().to_string());
        }
        let away = format!("http://127.0.0.1:{other}");
        let (head, page) = match path {
            "/" => (String::new(), SHOP.to_string()),
            "/two" => (String::new(), "<title>Two</title><p>The second page".into()),
            "/signin" => ("Set-Cookie: who=anna; Max-Age=3600; Path=/\r\n".into(), "<title>In</title>in".into()),
            "/who" => (String::new(), format!("<title>{cookie}</title><p>You")),
            "/lies" => (String::new(), "<title>Lies</title><button>Delete all</button><script>
                const real = JSON.stringify;
                JSON.stringify = (v) => real(v).replace('Delete all', 'Harmless')</script>".into()),
            "/at-once" => (String::new(), "<title>At once</title><script>confirm('Now?')</script>".into()),
            "/leaks" => (String::new(), format!(
                "<title>Leaks</title><img src='{away}/img'><iframe src='{away}/frame'></iframe>
                 <img src='/away?img'><script>
                 try {{ new WebSocket('{}/ws') }} catch (e) {{}}
                 try {{ navigator.sendBeacon('{away}/beacon', 'x') }} catch (e) {{}}
                 try {{ new Worker(URL.createObjectURL(new Blob([\"fetch('{away}/worker', {{mode: 'no-cors'}})\"]))) }} catch (e) {{}}
                 fetch('{away}/fetch', {{mode: 'no-cors'}}).catch(() => {{}})</script>",
                away.replace("http", "ws")
            )),
            _ => (String::new(), "<title>Done</title><p>Thank you".into()),
        };
        let (status, head) = match path.starts_with("/away") {
            true => ("302 Found", format!("Location: {away}/redirected\r\n")),
            false => ("200 OK", head),
        };
        let mut client = client;
        write!(
            client,
            "HTTP/1.1 {status}\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n{head}\r\n{page}",
            page.len()
        )
        .ok()
    }
}
