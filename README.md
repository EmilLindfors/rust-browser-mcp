# rust-browser-mcp

A local browser for an MCP agent, made for [korps](https://github.com/EmilLindfors/korps).
The agent can open pages, read them and fill in forms. Two things are not left
to the model:

- **Where it can go.** The browser reaches the sites you name and no others.
  That holds for everything a page loads, not only for the address bar.
- **What it submits.** Before a button is pressed, the person is asked, and
  shown what was filled in.

It speaks MCP 2026-07-28 and drives Chrome through
[agent-browser](https://github.com/vercel-labs/agent-browser). It is a first
version.

## Install

```bash
npm install -g agent-browser
```

```bash
cargo install --git https://github.com/EmilLindfors/rust-browser-mcp rust-browser-mcp
```

agent-browser finds the Chrome you have, or `agent-browser install` fetches
one. `--chrome` names another. This version was tested with agent-browser
0.45.1. That program changes quickly, so run the tests when you update it.

## Use it from korps

```toml
[handler.llm]
ask_caller = true

[features.mcp_client]
enabled = true

[[features.mcp_client.servers]]
name = "browser"
command = "rust-browser-mcp"
args = ["--allow", "example.com", "--allow", "*.example.com", "--profile", "work"]
```

`korps doctor --config agent.toml --connect` shows the tools the agent gets.
With `read_only = true` on the entry it can open and read pages, and not fill
in or press anything.

### A browser for each person

One server is one profile. For several people, run one server each, with its
own profile, port and token:

```bash
BROWSER_MCP_TOKEN="$ANNA_BROWSER_TOKEN" rust-browser-mcp --http 127.0.0.1:8101 --profile anna --allow example.com
```

```toml
[[features.mcp_client.servers]]
name = "browser"
people = [
  { id = "@anna:example.org", url = "http://127.0.0.1:8101/mcp", auth_token = "${ANNA_BROWSER_TOKEN}" },
  { id = "@ben:example.org", url = "http://127.0.0.1:8102/mcp", auth_token = "${BEN_BROWSER_TOKEN}" },
]
```

HTTP is served on loopback only, and the token must be 24 characters or more.

## Sign in to a site

Without `--profile`, nothing is kept when the server stops. With one, cookies
and sign-ins are kept. Sign in by hand, in a window, while no server uses the
profile:

```bash
rust-browser-mcp --profile work --allow example.com sign-in https://example.com/login
```

Everyone who can use the server can use those sign-ins. If the login is on
another site, allow that one too.

## Sites

| `--allow` | Reaches |
|---|---|
| `example.com` | That host, on ports 80 and 443 |
| `*.example.com` | Hosts under it, but not `example.com` itself |
| `localhost:3000` | That host on that port |
| `*` | Every public site |

A wildcard never leads to a private address, such as your router's or a cloud's
metadata service. A host you name in full may.

Many sites load styles, scripts and pictures from other hosts. When something
was not on the list, the tool's answer names it, so you can decide whether to
add it.

## What the person is asked

| Asked about first | Not asked about |
|---|---|
| Buttons, and anything else that can be clicked | Links to another page, and buttons that open a menu |
| Links that lead nowhere, which are buttons in disguise | Filling in a field, a checkbox or a list |
| Enter, Space and other keys | Tab, Escape, arrows and editing keys |
| OK in a dialog | Cancel in a dialog |

The question is made from the page and not from what the model says:

```text
On https://example.com: press the button “Place order”?
Filled in on this page:
- “Quantity”: “42”
- “Password”: (hidden)
```

A yes counts once, for that button, on the page as it was. If the page changed
in the meantime, nothing is pressed and the agent has to look again. A client
that cannot ask a person is refused.

`--no-ask SITE` presses without asking on a site you trust. `--no-ask '*'`
never asks.

## What this does not protect against

- A site that acts on something that is not asked about: a link that deletes, a
  checkbox or a field that saves at once, or a button marked as a menu that is
  not one. Only allow sites you would let the agent click around in.
- A page that tells the agent what to do. Page text is marked as data, but a
  model can still be fooled by it, and what the agent types can reach any site
  on the list.
- A button whose name says one thing and does another.

## Limits

- One page is in front at a time, and tool calls take turns.
- There is no upload, download or running of scripts.
- The browser connects directly. It cannot go through a company proxy.
- A page that shows a dialog while it loads takes 15 seconds to open.
- In a visible window, Chrome's own calls to Google are refused, and can be
  named beside the page's.

## Later: Servo

The plan is to replace Chrome with [Servo](https://servo.org) when it is good
enough. [The prototype](prototypes/servo/README.md) says what is missing.

## Tools

Reading: `navigate`, `snapshot`, `screenshot`, `scroll`, `go_back`,
`wait_for`, `tabs`, `console`.
Acting: `click`, `fill`, `select`, `press_key`, `answer_dialog`.

`rust-browser-mcp --help` lists the options.

## Tests

```bash
cargo test
```

The tests in a real browser need agent-browser and Chrome. `AGENT_BROWSER`,
`CHROME` and `CHROME_ARG` say which to use:

```bash
cargo test -- --ignored
```
