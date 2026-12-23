# Servo prototype

An experiment, and not part of the server. It finds out whether
[Servo](https://servo.org) could stand in for Chrome in rust-browser-mcp.

The answer for Servo 0.9.0, tried in December 2026 on Linux: it is close, and
not ready. It does nearly everything the server's tools need. What is missing
bears on safety, so it should not replace Chrome yet.

## What works

`check` passes on a small local site: loading through the server's own proxy,
finding links, buttons and fields, typing, passwords, checkboxes, sending a
form by button and by Enter, dialogs, new tabs, the console and pictures. A
dialog that opens while a page loads is seen at once. With Chrome, through
agent-browser, that takes 15 seconds. Cookies outlive a restart.

`look` was run on ten public pages, and the same script in Chrome. Servo found
every element Chrome did on nine of them, and 195 of 198 on the tenth. No page
crashed it.

## What does not

- **No layer holds the site list alone.** WebSockets go around the proxy. The
  request hook is shown the first address of a redirect and not where it
  leads, and it missed a beacon. With both, nothing got out in `limit both`. A
  WebSocket also looks its host up without the proxy's check for private
  addresses, so a wildcard on the list is weaker than with Chrome.
- **A page can lie about its buttons.** Servo's accessibility tree has no role
  for a button or a field, so `elements.js` reads them inside the page, where
  the page's scripts can change the answer. The question a person is asked
  would be made from that. `check` shows it.
- **Pages run inside the server's process here.** Servo can use more than one
  process and a sandbox. Neither was tried.
- **Some pages look wrong.** A stylesheet let in by a nonce in the site's
  Content-Security-Policy is not applied, which leaves hex.pm bare and shows
  what it hides. Icons are missing on nodejs.org, bitbucket.org and crates.io.
- **Cookies are written when Servo shuts down**, so a crash loses new sign-ins.
- A drop-down list is set by script here. Uploads, downloads, frames from
  another site and signing in to a real account were not tried.

## Run it

It needs EGL, also without a display. On Ubuntu:

```bash
sudo apt-get install -y libegl1 libegl-mesa0 libgl1-mesa-dri
```

The first build took about ten minutes on four cores, and 2.5 GB of disk.

```bash
cargo run -- check
```

```bash
cargo run -- limit both
```

`limit` takes `none`, `proxy`, `hook` or `both`, and says what got out.

```bash
cargo run -- look /tmp https://example.com
```

`look` saves a picture of each page in the folder. `LOOK_PROXY` and
`LOOK_CERTIFICATES` name another proxy and its certificates.

## When it replaces Chrome

The plan is to move the server to Servo once it is good enough. That is when
all of these hold:

- [ ] WebSockets go through the proxy. `limit proxy` prints `got out: []`.
- [ ] A page cannot change the names the person is shown. Either Servo's
      accessibility tree has buttons and fields, or a script can run apart from
      the page's own. `check` then has no `gap` line.
- [ ] Pages run in a sandboxed process of their own.
- [ ] `check` passes, and `look` finds what Chrome finds on the sites in use,
      with their styles applied.
- [ ] Signing in to a real account works, and is kept if the server is killed.

To try a new version, set it in `Cargo.toml`, then:

```bash
cargo update -p servo && cargo run -- check && cargo run -- limit proxy
```

The accessibility tree is not used here yet. To see whether it has gained
buttons, look for `Role::Button` in `accessibility/` of the `servo-layout`
crate.

| Servo | Tried | Result |
|---|---|---|
| 0.9.0 | December 2026 | Not yet: none of the first three, and the rest in part |
