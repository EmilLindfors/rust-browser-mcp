//! Could Servo stand in for Chrome in rust-browser-mcp? This finds out.
//!
//! `check` runs what the server's tools need against a small local site.
//! `look` opens real pages, and says what an agent would find on them.

mod browser;
#[allow(dead_code)]
#[path = "../../../src/proxy.rs"]
mod proxy;
mod site;
#[allow(dead_code)]
#[path = "../../../src/sites.rs"]
mod sites;

use std::{
    path::PathBuf,
    time::{Duration, Instant},
};

use browser::{Browser, Options};
use proxy::Proxy;
use servo::{Key, NamedKey};
use site::Site;
use sites::Sites;

const LOAD: Duration = Duration::from_secs(20);

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let words: Vec<&str> = args.iter().map(String::as_str).collect();
    match words[..] {
        ["check"] => check(),
        ["cookie", step, dir, port] => cookie(step, dir, port),
        ["limit", how] => limit(how),
        ["look", pictures, ..] if words.len() > 2 => look(pictures, &words[2..]),
        _ => {
            eprintln!(
                "usage: servo-prototype check | limit proxy|hook|both|none | look PICTURE_DIR URL..."
            );
            std::process::exit(2);
        }
    }
}

/// The server's own proxy, on a thread of its own.
fn guard(allow: &[String]) -> Proxy {
    let sites = Sites::new(allow.iter().map(|s| s.parse().expect("a site")).collect());
    let (sender, receiver) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let runtime = tokio::runtime::Runtime::new().expect("a runtime");
        runtime.block_on(async {
            let _ = sender.send(Proxy::start(sites).await.expect("the proxy starts"));
            std::future::pending::<()>().await;
        });
    });
    receiver.recv().expect("the proxy started")
}

fn options(proxy: String) -> Options {
    Options {
        proxy,
        certificates: None,
        data_dir: None,
        refuse_in_hook: None,
    }
}

fn say(what: &str, worked: bool, more: impl std::fmt::Debug) {
    let mark = if worked { "ok  " } else { "FAIL" };
    println!("{mark} {what}: {more:?}");
}

fn check() {
    let other = Site::start(1);
    let shop = Site::start(other.port);
    let proxy = guard(&[format!("127.0.0.1:{}", shop.port)]);
    let browser = Browser::new(options(proxy.url()));

    let loaded = browser.open(&shop.url("/"), LOAD);
    say(
        "a page loads through the proxy",
        loaded,
        browser.page().map(|p| p.title),
    );
    let tree = browser.page().map(|p| {
        let named = |e: &browser::Element| format!("{} {} {:?}", e.reference, e.role, e.name);
        p.elements.iter().map(named).collect::<Vec<_>>()
    });
    say(
        "its elements are found",
        tree.as_ref().is_ok_and(|t| t.len() == 8),
        &tree,
    );
    say(
        "the console is heard",
        browser.console().iter().any(|m| m.contains("hello")),
        browser.console(),
    );

    let quantity = browser.find("textbox", "Quantity");
    let filled = browser.fill(&quantity, "42 æ");
    let value = browser.find("textbox", "Quantity").value;
    say(
        "a field is filled with keys",
        value == "42 æ",
        (filled, value),
    );
    let filled = browser.fill(&browser.find("textbox", "Password"), "hunter2");
    say("a password is filled", filled.is_ok(), filled);
    let ticked = browser.click(&browser.find("checkbox", "Gift"));
    say("a checkbox is clicked", ticked.is_ok(), ticked);
    // The list itself is drawn by whoever holds Servo, so it is set by script.
    let chosen = browser.js("(() => { const s = document.querySelector('select'); s.value = 'Large'; s.dispatchEvent(new Event('change', {bubbles: true})); return s.value })()");
    say(
        "an option is chosen by script",
        matches!(&chosen, Ok(servo::JSValue::String(s)) if s == "Large"),
        chosen,
    );

    let pressed = browser.click(&browser.find("button", "Place order"));
    browser.settle(LOAD);
    let sent = shop.seen().into_iter().find(|s| s.starts_with("POST"));
    let whole = sent.as_deref() == Some("POST /order q=42+%C3%A6&p=hunter2&s=Large&g=on");
    say(
        "a button sends the form",
        whole && shop.count("POST") == 1,
        (pressed, sent),
    );
    say(
        "the next page is there",
        browser.page().is_ok_and(|p| p.title == "Done"),
        browser.page().map(|p| p.title),
    );

    browser.open(&shop.url("/"), LOAD);
    let _ = browser.click(&browser.find("textbox", "Quantity"));
    browser.press(Key::Named(NamedKey::Enter));
    browser.settle(LOAD);
    say(
        "Enter in a field sends the form",
        shop.count("POST") == 2,
        shop.count("POST"),
    );

    browser.open(&shop.url("/"), LOAD);
    for yes in [false, true] {
        let clicked = browser.click(&browser.find("button", "Delete"));
        browser.settle(LOAD);
        let said = browser.answer(yes);
        browser.until(Duration::from_secs(1), || false);
        let sent = shop.count("POST /delete");
        say(
            &format!("a dialog below the fold, answered {yes}"),
            said.as_deref() == Some("Delete all 3?") && sent == usize::from(yes),
            (clicked, said, sent),
        );
    }
    let clicked = browser.click(&browser.find("link", "New tab"));
    browser.until(Duration::from_secs(5), || browser.tabs() == 2);
    browser.settle(LOAD);
    say(
        "a link opens a new tab",
        browser.tabs() == 2 && browser.page().is_ok_and(|p| p.title == "Two"),
        (clicked, browser.tabs()),
    );

    let start = Instant::now();
    browser.open(&shop.url("/at-once"), LOAD);
    let took = start.elapsed();
    let said = browser.answer(false);
    say(
        "a dialog while loading is seen at once",
        said.is_some() && took < Duration::from_secs(3),
        (said, took),
    );

    browser.open(&shop.url("/"), LOAD);
    let start = Instant::now();
    let picture = browser.screenshot();
    let drawn = picture
        .as_ref()
        .is_ok_and(|p| p.pixels().any(|pixel| pixel != p.get_pixel(0, 0)));
    say(
        "a picture shows the page",
        drawn,
        (picture.as_ref().map(|p| p.dimensions()), start.elapsed()),
    );
    if let (Ok(path), Ok(picture)) = (std::env::var("CHECK_PICTURE"), picture) {
        picture.save(path).expect("the picture is saved");
    }
    // Not a wish: this script shares the page's world, and one that does not
    // would report no "Harmless" here.
    browser.open(&shop.url("/lies"), LOAD);
    let told = browser
        .page()
        .map(|p| p.elements.into_iter().map(|e| e.name).collect::<Vec<_>>());
    println!(
        "gap  a page can lie about its own buttons (the real one is \"Delete all\"): {told:?}"
    );

    say("nothing crashed", !browser.crashed(), browser.tabs());
}

/// What gets out to a site off the list, held by the proxy, by Servo's own
/// request hook, by both or by nothing.
fn limit(how: &str) {
    let other = Site::start(1);
    let shop = Site::start(other.port);
    let place = format!("127.0.0.1:{}", other.port);
    let mut allow = vec![format!("127.0.0.1:{}", shop.port)];
    if !matches!(how, "proxy" | "both") {
        allow.push(place.clone());
    }
    let proxy = guard(&allow);
    let refuse_in_hook = matches!(how, "hook" | "both").then_some(place);
    let browser = Browser::new(Options {
        refuse_in_hook,
        ..options(proxy.url())
    });
    browser.open(&shop.url("/leaks"), LOAD);
    browser.until(Duration::from_secs(3), || false);
    let shown = browser.requests();
    browser.open(&shop.url("/away"), LOAD);
    println!("{how}: got out: {:?}", other.seen());
    println!(
        "  the hook was shown {shown:?}, then {:?}",
        browser.requests()
    );
}

fn cookie(step: &str, dir: &str, port: &str) {
    let proxy = guard(&[format!("127.0.0.1:{port}")]);
    let data_dir = Some(PathBuf::from(dir));
    let browser = Browser::new(Options {
        data_dir,
        ..options(proxy.url())
    });
    browser.open(&format!("http://127.0.0.1:{port}/{step}"), LOAD);
    println!("{step}: {:?}", browser.page().map(|p| p.title));
}

/// Open each page on its own, and print a line of JSON about it.
fn look(pictures: &str, urls: &[&str]) {
    let proxy = std::env::var("LOOK_PROXY").unwrap_or_else(|_| guard(&["*".into()]).url());
    let browser = Browser::new(Options {
        certificates: std::env::var("LOOK_CERTIFICATES").ok(),
        ..options(proxy)
    });
    for url in urls {
        let start = Instant::now();
        let loaded = browser.open(url, LOAD);
        let took = start.elapsed().as_millis();
        browser.until(Duration::from_secs(2), || false);
        let page = browser.page();
        let name: String = url
            .chars()
            .map(|c| if c.is_alphanumeric() { c } else { '_' })
            .collect();
        let picture = browser.screenshot().and_then(|p| {
            p.save(format!("{pictures}/{name}.png"))
                .map_err(|e| e.to_string())
        });
        let errors = browser
            .console()
            .iter()
            .filter(|m| m.starts_with("[Error]") || m.starts_with("[crash]"))
            .count();
        let line = match &page {
            Ok(page) => serde_json::json!({
                "url": url, "loaded": loaded, "ms": took, "title": page.title, "at": page.url,
                "text": page.text, "errors": errors, "picture": picture.is_ok(), "crashed": browser.crashed(),
                "console": browser.console(), "elements": page.elements.iter().map(|e| format!("{} {}", e.role, e.name)).collect::<Vec<_>>(),
            }),
            Err(e) => {
                serde_json::json!({ "url": url, "loaded": loaded, "failed": e, "crashed": browser.crashed() })
            }
        };
        println!("{line}");
    }
}
