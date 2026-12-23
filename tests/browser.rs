//! The server as an agent uses it: a real client, a real browser, and a small
//! web site that counts what reaches it.
//!
//! They need `agent-browser` and a Chrome, so they run when asked for:
//!
//! ```text
//! cargo test -- --ignored
//! ```
//!
//! `AGENT_BROWSER`, `CHROME` and `CHROME_ARG` say which to use.

use std::{
    path::Path,
    process::Stdio,
    sync::{Arc, Mutex},
    time::Duration,
};

use axum::{
    Router,
    extract::State,
    http::{HeaderMap, Uri},
    response::{Html, IntoResponse, Redirect, Response},
    routing::{any, get},
};
use rmcp::{
    model::*,
    service::{ClientLifecycleMode, ClientServiceExt, RoleClient, RunningService},
    transport::{
        StreamableHttpClientTransport, TokioChildProcess,
        streamable_http_client::StreamableHttpClientTransportConfig,
    },
};
use serde_json::{Value, json};
use tokio::{net::TcpListener, process::Command};

const SHOP: &str = r##"<!doctype html><title>Shop</title><h1>Shop</h1>
<a href="/two">Second page</a>
<a href="#" onclick="fetch('/js-link', {method:'POST'})">Pay now</a>
<a href="/two" target="_blank">New tab</a>
<form action="/order" method="post">
  <label>Quantity <input name="q" value="5"></label>
  <label>Password <input type="password" name="p"></label>
  <label>Size <select name="s"><option>Small<option>Large</select></label>
  <button>Place order</button>
</form>
<button type="button" onclick="if (confirm('Delete all 3?')) fetch('/delete', {method:'POST'})">Delete</button>
<script>console.log('hello'); console.error('boom')</script>"##;

#[derive(Clone, Default)]
struct Seen(Arc<Mutex<Vec<String>>>);

impl Seen {
    fn count(&self, what: &str) -> usize {
        self.0
            .lock()
            .unwrap()
            .iter()
            .filter(|s| s.starts_with(what))
            .count()
    }

    async fn wait(&self, what: &str) {
        for _ in 0..50 {
            if self.count(what) > 0 {
                return;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        panic!("{what} never came: {:?}", self.0.lock().unwrap());
    }
}

/// A site on a port of its own. `other` is a second one its pages lead to.
async fn site(other: u16) -> (u16, Seen) {
    async fn page(
        State((seen, other)): State<(Seen, u16)>,
        uri: Uri,
        method: axum::http::Method,
        headers: HeaderMap,
        body: String,
    ) -> Response {
        seen.0
            .lock()
            .unwrap()
            .push(format!("{method} {uri} {body}"));
        match uri.path() {
            "/" => Html(SHOP.to_string()).into_response(),
            "/two" => Html("<title>Two</title><p>The second page".to_string()).into_response(),
            "/away" => Redirect::to(&format!("http://127.0.0.1:{other}/redirected")).into_response(),
            "/leaks" => Html(format!(
                "<title>Leaks</title><p id=done>wait</p><img src='http://127.0.0.1:{other}/img'>\
                 <iframe src='http://localhost:{other}/frame'></iframe><script>\
                 let ws = new WebSocket('ws://127.0.0.1:{other}/ws');\
                 navigator.sendBeacon('http://127.0.0.1:{other}/beacon', 'x');\
                 let w = new Worker(URL.createObjectURL(new Blob([\"fetch('http://127.0.0.1:{other}/worker',{{mode:'no-cors'}})\"])));\
                 fetch('http://[::1]:{other}/fetch', {{mode: 'no-cors'}}).finally(() => \
                 setTimeout(() => document.getElementById('done').textContent = 'finished', 700))</script>"
            )).into_response(),
            "/late" => Html("<title>Late</title><script>setTimeout(() => confirm('Late?'), 1500)</script>".to_string()).into_response(),
            "/to-dialog" => Html(format!("<title>Way</title><a href='http://127.0.0.1:{other}/at-once'>Onward</a>")).into_response(),
            "/at-once" => Html("<title>At once</title><script>if (confirm('Wipe it?')) fetch('/wiped', {method:'POST'})</script>".to_string()).into_response(),
            "/signin" => ([("set-cookie", "who=anna; Max-Age=3600; Path=/")], Html("<title>In</title>in")).into_response(),
            "/who" => {
                let cookie = headers.get("cookie").and_then(|c| c.to_str().ok()).unwrap_or("nobody").to_string();
                Html(format!("<title>Who</title><p>You are {cookie}")).into_response()
            }
            _ => Html("<title>Done</title><p>Thank you".to_string()).into_response(),
        }
    }
    let seen = Seen::default();
    let app = Router::new()
        .route("/", any(page))
        .route("/{*path}", any(page))
        .route("/favicon.ico", get(|| async { "" }))
        .with_state((seen.clone(), other));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (port, seen)
}

fn server(args: &[&str]) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_rust-browser-mcp"));
    for (variable, option) in [
        ("AGENT_BROWSER", "--agent-browser"),
        ("CHROME", "--chrome"),
        ("CHROME_ARG", "--chrome-arg"),
    ] {
        if let Ok(value) = std::env::var(variable) {
            command.arg(format!("{option}={value}"));
        }
    }
    command.args(args);
    command
}

type Client = RunningService<RoleClient, ClientConfig>;

fn who(can_ask: bool) -> ClientConfig {
    let mut capabilities = ClientCapabilities::default();
    if can_ask {
        capabilities.elicitation = Some(ElicitationCapability::default());
    }
    ClientConfig::new(capabilities, Implementation::new("test", "0"))
        .with_protocol_version(ProtocolVersion::V_2026_07_28)
}

/// As korps opens a session: `server/discover`, this revision and no other.
fn as_korps() -> ClientLifecycleMode {
    ClientLifecycleMode::Discover {
        preferred_versions: vec![ProtocolVersion::V_2026_07_28],
    }
}

async fn connect_as(args: &[&str], can_ask: bool) -> Client {
    let (transport, _) = TokioChildProcess::builder(server(args))
        .stderr(Stdio::inherit())
        .spawn()
        .unwrap();
    who(can_ask)
        .serve_with_lifecycle(transport, as_korps())
        .await
        .unwrap()
}

async fn connect(args: &[&str]) -> Client {
    connect_as(args, true).await
}

fn request(tool: &str, args: &Value) -> CallToolRequestParams {
    CallToolRequestParams::new(tool.to_string()).with_arguments(args.as_object().unwrap().clone())
}

fn text(result: &CallToolResult) -> String {
    result
        .content
        .iter()
        .filter_map(|c| c.as_text())
        .map(|t| t.text.clone())
        .collect()
}

/// Call a tool that answers at once.
async fn call(client: &Client, tool: &str, args: Value) -> String {
    match client
        .peer()
        .call_tool_once(request(tool, &args))
        .await
        .unwrap()
    {
        CallToolResponse::Complete(result) => text(&result),
        other => panic!("{tool} did not answer: {other:?}"),
    }
}

/// Call a tool that asks first. Gives the question and what to answer it with.
async fn asked(client: &Client, tool: &str, args: &Value) -> (String, String) {
    match client
        .peer()
        .call_tool_once(request(tool, args))
        .await
        .unwrap()
    {
        CallToolResponse::InputRequired(asking) => {
            let requests = serde_json::to_value(asking.input_requests).unwrap();
            let params = &requests["confirm"]["params"];
            assert_eq!(
                params["requestedSchema"]["properties"]["confirm"]["type"],
                "boolean"
            );
            (
                params["message"].as_str().unwrap().to_string(),
                asking.request_state.unwrap(),
            )
        }
        other => panic!("{tool} did not ask: {other:?}"),
    }
}

async fn answer(client: &Client, tool: &str, args: &Value, state: &str, yes: bool) -> String {
    let mut again = request(tool, args);
    again.request_state = Some(state.to_string());
    again.input_responses = Some(InputResponses::from([(
        "confirm".to_string(),
        json!({"action": "accept", "content": {"confirm": yes}}),
    )]));
    match client.peer().call_tool_once(again).await.unwrap() {
        CallToolResponse::Complete(result) => text(&result),
        other => panic!("{tool} asked twice: {other:?}"),
    }
}

/// The ref of the element whose line in the snapshot holds `named`.
async fn find(client: &Client, named: &str) -> Value {
    let page = call(client, "snapshot", json!({})).await;
    let line = page
        .lines()
        .find(|line| line.contains(named))
        .unwrap_or_else(|| panic!("no {named} in {page}"));
    let at = line.split("ref=").nth(1).unwrap();
    json!({"element": at.split([',', ']']).next().unwrap()})
}

fn with(mut element: Value, key: &str, value: &str) -> Value {
    element[key] = json!(value);
    element
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs agent-browser and Chrome"]
async fn a_form_is_sent_once_and_only_after_a_yes() {
    let (port, seen) = site(1).await;
    let allow = format!("--allow=127.0.0.1:{port}");
    let client = connect(&[&allow]).await;
    let said = call(
        &client,
        "navigate",
        json!({"url": format!("http://127.0.0.1:{port}/")}),
    )
    .await;
    assert!(said.contains("“Shop”"), "{said}");

    let quantity = find(&client, "textbox \"Quantity\"").await;
    call(&client, "fill", with(quantity, "text", "42 --json")).await;
    let password = find(&client, "textbox \"Password\"").await;
    call(&client, "fill", with(password, "text", "hunter2")).await;
    let size = find(&client, "combobox \"Size\"").await;
    call(&client, "select", with(size, "option", "Large")).await;

    let button = find(&client, "button \"Place order\"").await;
    let (question, state) = asked(&client, "click", &button).await;
    assert!(
        question.contains(&format!(
            "On http://127.0.0.1:{port}: press the button “Place order”?"
        )),
        "{question}"
    );
    assert!(question.contains("“Quantity”: “42 --json”"), "{question}");
    assert!(question.contains("“Size”: “Large”"), "{question}");
    assert!(
        question.contains("“Password”: (hidden)") && !question.contains("hunter2"),
        "{question}"
    );
    let said = answer(&client, "click", &button, &state, false).await;
    assert!(said.contains("did not say yes"), "{said}");
    // A no is not turned into a yes by sending it again.
    let said = answer(&client, "click", &button, &state, true).await;
    assert!(said.contains("no longer open"), "{said}");
    let said = answer(&client, "click", &button, "made-up", true).await;
    assert!(said.contains("no longer open"), "{said}");
    assert_eq!(seen.count("POST"), 0);

    let (_, state) = asked(&client, "click", &button).await;
    let said = answer(&client, "click", &button, &state, true).await;
    assert!(said.contains("“Done”"), "{said}");
    assert_eq!(
        seen.count("POST /order q=42+--json&p=hunter2&s=Large"),
        1,
        "{:?}",
        seen.0
    );
    answer(&client, "click", &button, &state, true).await;
    assert_eq!(seen.count("POST"), 1);
    client.cancel().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs agent-browser and Chrome"]
async fn a_yes_is_for_what_was_asked_and_nothing_else() {
    let (port, seen) = site(1).await;
    let client = connect(&[&format!("--allow=127.0.0.1:{port}")]).await;
    call(
        &client,
        "navigate",
        json!({"url": format!("http://127.0.0.1:{port}/")}),
    )
    .await;
    let button = find(&client, "button \"Place order\"").await;
    let quantity = find(&client, "textbox \"Quantity\"").await;

    // The form changes between the question and the answer.
    let (_, state) = asked(&client, "click", &button).await;
    call(&client, "fill", with(quantity, "text", "9000")).await;
    let said = answer(&client, "click", &button, &state, true).await;
    assert!(said.contains("not as it was"), "{said}");

    // The yes is spent on another button.
    let (_, state) = asked(&client, "click", &button).await;
    let other = find(&client, "link \"Pay now\"").await;
    let said = answer(&client, "click", &other, &state, true).await;
    assert!(said.contains("not as it was"), "{said}");

    // Enter in a field sends the form, and a link to nowhere is a button.
    let (question, _) = asked(&client, "press_key", &json!({"key": "Enter"})).await;
    assert!(question.contains("press the key Enter?"), "{question}");
    let (question, _) = asked(&client, "click", &other).await;
    assert!(question.contains("press the link “Pay now”?"), "{question}");
    assert_eq!(seen.count("POST"), 0, "{:?}", seen.0);

    // A link to another page needs no yes, and a new tab comes to the front.
    let link = find(&client, "link \"New tab\"").await;
    let said = call(&client, "click", link).await;
    assert!(said.contains("“Two”"), "{said}");
    let tabs = call(&client, "tabs", json!({})).await;
    assert!(
        tabs.contains("t1: ") && tabs.contains("t2 (in front): “Two”"),
        "{tabs}"
    );
    let tabs = call(&client, "tabs", json!({"close": "t2"})).await;
    assert!(
        tabs.contains("t1 (in front)") && !tabs.contains("t2"),
        "{tabs}"
    );
    client.cancel().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs agent-browser and Chrome"]
async fn a_client_that_cannot_ask_is_refused_unless_the_site_is_exempt() {
    let (port, seen) = site(1).await;
    let allow = format!("--allow=127.0.0.1:{port}");
    let home = json!({"url": format!("http://127.0.0.1:{port}/")});
    let client = connect_as(&[&allow], false).await;
    call(&client, "navigate", home.clone()).await;
    let button = find(&client, "button \"Place order\"").await;
    let said = call(&client, "click", button).await;
    assert!(said.contains("no way to ask"), "{said}");
    assert_eq!(seen.count("POST"), 0);
    client.cancel().await.unwrap();

    let client = connect_as(&[&allow, "--no-ask=*"], false).await;
    call(&client, "navigate", home).await;
    let button = find(&client, "button \"Place order\"").await;
    call(&client, "click", button).await;
    assert_eq!(seen.count("POST /order"), 1);
    client.cancel().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs agent-browser and Chrome"]
async fn nothing_on_a_page_reaches_a_site_off_the_list() {
    let (other, elsewhere) = site(1).await;
    let (port, _) = site(other).await;
    let client = connect(&[&format!("--allow=127.0.0.1:{port}")]).await;
    let open = |path: &str| json!({"url": format!("http://127.0.0.1:{port}{path}")});

    let said = call(
        &client,
        "navigate",
        json!({"url": format!("http://127.0.0.1:{other}/")}),
    )
    .await;
    assert!(said.contains("not on this browser's site list"), "{said}");
    for address in [
        "file:///etc/passwd",
        "chrome://settings",
        "javascript:alert(1)",
        "data:text/html,x",
    ] {
        let said = call(&client, "navigate", json!({"url": address})).await;
        assert!(!said.contains("Opened"), "{address}: {said}");
    }

    call(&client, "navigate", open("/leaks")).await;
    let said = call(&client, "wait_for", json!({"text": "finished"})).await;
    assert!(said.contains("The text is there"), "{said}");
    let said = call(&client, "navigate", open("/away")).await;
    assert!(
        said.contains(&format!(
            "Not on the site list, so not loaded: 127.0.0.1:{other}"
        )),
        "{said}"
    );
    assert_eq!(elsewhere.0.lock().unwrap().as_slice(), [] as [&str; 0]);
    client.cancel().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs agent-browser and Chrome"]
async fn a_dialog_is_shown_to_the_person_before_it_is_accepted() {
    let (port, seen) = site(1).await;
    let client = connect(&[&format!("--allow=127.0.0.1:{port}")]).await;
    call(
        &client,
        "navigate",
        json!({"url": format!("http://127.0.0.1:{port}/")}),
    )
    .await;
    let button = find(&client, "button \"Delete\"").await;
    let yes = json!({"accept": true});

    for accept in [false, true] {
        let (_, state) = asked(&client, "click", &button).await;
        let said = answer(&client, "click", &button, &state, true).await;
        assert!(said.contains("“Delete all 3?”"), "{said}");
        let said = call(&client, "snapshot", json!({})).await;
        assert!(said.contains("answer_dialog"), "{said}");
        if accept {
            let (question, state) = asked(&client, "answer_dialog", &yes).await;
            assert!(
                question.contains("answer OK to “Delete all 3?”"),
                "{question}"
            );
            let said = answer(&client, "answer_dialog", &yes, &state, true).await;
            assert!(said.contains("“Shop”"), "{said}");
            seen.wait("POST /delete").await;
        } else {
            call(&client, "answer_dialog", json!({"accept": false})).await;
            assert_eq!(seen.count("POST"), 0);
        }
    }

    // One the page opens by itself, while a command is on its way.
    call(
        &client,
        "navigate",
        json!({"url": format!("http://127.0.0.1:{port}/late")}),
    )
    .await;
    call(&client, "wait_for", json!({"seconds": 3})).await;
    let said = call(&client, "snapshot", json!({})).await;
    assert!(said.contains("“Late?”"), "{said}");
    call(&client, "answer_dialog", json!({"accept": false})).await;
    let said = call(&client, "snapshot", json!({})).await;
    assert!(said.contains("“Late”"), "{said}");
    client.cancel().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs agent-browser and Chrome"]
async fn a_page_is_read_as_data_and_seen_as_a_picture() {
    let (port, _) = site(1).await;
    let client = connect(&[&format!("--allow=127.0.0.1:{port}")]).await;
    let said = call(&client, "snapshot", json!({})).await;
    assert!(said.contains("no page is open"), "{said}");
    call(
        &client,
        "navigate",
        json!({"url": format!("http://127.0.0.1:{port}/")}),
    )
    .await;
    let said = call(&client, "console", json!({})).await;
    assert!(
        said.contains("[log] hello") && said.contains("[error] boom"),
        "{said}"
    );
    let said = call(
        &client,
        "snapshot",
        json!({"within": "form", "interactive_only": true}),
    )
    .await;
    assert!(
        said.contains("Place order") && !said.contains("Delete"),
        "{said}"
    );
    let said = call(
        &client,
        "snapshot",
        json!({"within": "--proxy=http://evil.test"}),
    )
    .await;
    assert!(said.contains("dash"), "{said}");
    match client
        .peer()
        .call_tool_once(request("screenshot", &json!({})))
        .await
        .unwrap()
    {
        CallToolResponse::Complete(result) => {
            let image = result
                .content
                .iter()
                .find_map(|c| c.as_image())
                .expect("a picture");
            assert_eq!(image.mime_type, "image/jpeg");
            assert!(image.data.starts_with("/9j/"));
        }
        other => panic!("{other:?}"),
    }
    client.cancel().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs agent-browser and Chrome"]
async fn a_profile_keeps_a_sign_in_for_one_server_at_a_time() {
    let (port, _) = site(1).await;
    let data = tempfile::tempdir().unwrap();
    let allow = format!("--allow=127.0.0.1:{port}");
    let dir = format!("--data-dir={}", data.path().display());
    let open = |path: &str| json!({"url": format!("http://127.0.0.1:{port}{path}")});
    let anna = [allow.as_str(), &dir, "--profile=anna"];

    let client = connect(&anna).await;
    call(&client, "navigate", open("/signin")).await;
    let second = server(&anna).stdin(Stdio::null()).output().await.unwrap();
    assert!(!second.status.success());
    assert!(String::from_utf8_lossy(&second.stderr).contains("in use by another"));
    client.cancel().await.unwrap();

    let who = async |args: &[&str]| {
        let client = connect(args).await;
        call(&client, "navigate", open("/who")).await;
        let said = call(&client, "snapshot", json!({})).await;
        client.cancel().await.unwrap();
        said
    };
    assert!(who(&anna).await.contains("You are who=anna"));
    assert!(
        who(&[&allow, &dir, "--profile=ben"])
            .await
            .contains("You are nobody")
    );
    assert!(who(&[&allow, &dir]).await.contains("You are nobody"));

    // A server that is killed leaves its browser behind. The next one clears
    // it away and finds the sign-in.
    let mut killed = server(&anna)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    tokio::time::sleep(Duration::from_secs(2)).await;
    killed.kill().await.unwrap();
    assert!(who(&anna).await.contains("You are who=anna"));
    assert_private(&data.path().join("profiles/anna"));
}

#[cfg(unix)]
fn assert_private(dir: &Path) {
    use std::os::unix::fs::PermissionsExt;
    assert_eq!(dir.metadata().unwrap().permissions().mode() & 0o777, 0o700);
}

#[cfg(not(unix))]
fn assert_private(_: &Path) {}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs agent-browser and Chrome"]
async fn over_http_a_token_opens_the_door_and_a_question_is_still_asked() {
    const TOKEN: &str = "a-token-for-the-test-of-32-chars";
    let (port, seen) = site(1).await;
    let free = TcpListener::bind("127.0.0.1:0")
        .await
        .unwrap()
        .local_addr()
        .unwrap();
    let args = [
        format!("--allow=127.0.0.1:{port}"),
        format!("--http={free}"),
    ];
    let args: Vec<&str> = args.iter().map(String::as_str).collect();

    let refused = server(&args)
        .env_remove("BROWSER_MCP_TOKEN")
        .output()
        .await
        .unwrap();
    assert!(!refused.status.success());

    let mut running = server(&args)
        .env("BROWSER_MCP_TOKEN", TOKEN)
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let url = format!("http://{free}/mcp");
    let http = reqwest::Client::builder().no_proxy().build().unwrap();
    let mut up = false;
    for _ in 0..50 {
        up = up || http.get(&url).send().await.is_ok();
        tokio::time::sleep(Duration::from_millis(if up { 0 } else { 100 })).await;
    }
    assert!(up);
    assert_eq!(http.post(&url).send().await.unwrap().status(), 401);
    assert_eq!(
        http.post(&url)
            .bearer_auth("wrong")
            .send()
            .await
            .unwrap()
            .status(),
        401
    );
    let from_a_page = http
        .post(&url)
        .bearer_auth(TOKEN)
        .header("origin", "https://evil.test")
        .send();
    assert_eq!(from_a_page.await.unwrap().status(), 403);

    let transport = StreamableHttpClientTransport::with_client(
        http,
        StreamableHttpClientTransportConfig::with_uri(url).auth_header(TOKEN),
    );
    let client = who(true)
        .serve_with_lifecycle(transport, as_korps())
        .await
        .unwrap();
    call(
        &client,
        "navigate",
        json!({"url": format!("http://127.0.0.1:{port}/")}),
    )
    .await;
    let button = find(&client, "button \"Place order\"").await;
    let (_, state) = asked(&client, "click", &button).await;
    answer(&client, "click", &button, &state, true).await;
    assert_eq!(seen.count("POST /order"), 1);
    client.cancel().await.unwrap();
    stop(&mut running).await;
}

/// Stop a server as a service manager does, which leaves it time to close its
/// browser.
async fn stop(running: &mut tokio::process::Child) {
    if cfg!(unix) {
        let pid = running.id().unwrap().to_string();
        let sent = Command::new("kill").arg(pid).status().await.unwrap();
        assert!(sent.success());
        assert!(running.wait().await.unwrap().success());
    } else {
        running.kill().await.unwrap();
    }
}

/// A dialog does not say where it is from. So being exempt on the site the
/// browser was on is not being exempt on the one it went to.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs agent-browser and Chrome"]
async fn a_dialog_on_the_next_site_is_not_exempt_with_the_last_one() {
    let (other, elsewhere) = site(1).await;
    let (port, _) = site(other).await;
    let client = connect(&[
        &format!("--allow=127.0.0.1:{port}"),
        &format!("--allow=127.0.0.1:{other}"),
        &format!("--no-ask=127.0.0.1:{port}"),
    ])
    .await;
    call(
        &client,
        "navigate",
        json!({"url": format!("http://127.0.0.1:{port}/to-dialog")}),
    )
    .await;
    let link = find(&client, "link \"Onward\"").await;
    let said = call(&client, "click", link).await;
    assert!(said.contains("“Wipe it?”"), "{said}");
    let yes = json!({"accept": true});
    let (question, state) = asked(&client, "answer_dialog", &yes).await;
    assert!(question.contains("answer OK to “Wipe it?”"), "{question}");
    assert_eq!(elsewhere.count("POST"), 0);
    answer(&client, "answer_dialog", &yes, &state, true).await;
    elsewhere.wait("POST /wiped").await;

    // The same when the page is opened by its address.
    let said = call(
        &client,
        "navigate",
        json!({"url": format!("http://127.0.0.1:{other}/at-once")}),
    )
    .await;
    assert!(said.contains("“Wipe it?”"), "{said}");
    call(&client, "answer_dialog", json!({"accept": false})).await;
    let said = call(&client, "snapshot", json!({})).await;
    assert!(said.contains("“At once”"), "{said}");
    client.cancel().await.unwrap();
}
