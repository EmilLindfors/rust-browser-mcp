// What an agent can act on, as JSON: ref, role, name, value and where it is.
// Servo 0.9 gives its own accessibility tree no buttons or fields, so this
// reads them from the document. The page's own scripts share this world and
// can lie to it.
(() => {
  const ROLES = { button: "button", summary: "button", select: "combobox", textarea: "textbox" };
  const INPUTS = { submit: "button", button: "button", reset: "button", image: "button",
    checkbox: "checkbox", radio: "radio", range: "slider", number: "spinbutton", search: "searchbox" };
  const words = (s) => (s || "").replace(/\s+/g, " ").trim();
  const roleOf = (e) => {
    const said = words(e.getAttribute("role")).split(" ")[0];
    if (said) return said;
    const tag = e.localName;
    if (tag === "a") return e.hasAttribute("href") ? "link" : "";
    if (tag === "input") return e.type === "hidden" ? "" : INPUTS[e.type] || "textbox";
    if (ROLES[tag]) return ROLES[tag];
    if (e.isContentEditable && !e.parentElement?.isContentEditable) return "textbox";
    return e.hasAttribute("onclick") ? "generic" : "";
  };
  const ACTS = new Set(["button", "link", "textbox", "searchbox", "combobox", "checkbox", "radio",
    "slider", "spinbutton", "switch", "tab", "menuitem", "option", "generic"]);
  const nameOf = (e) => {
    const by = words(e.getAttribute("aria-labelledby"));
    if (by) {
      const text = words(by.split(" ").map((id) => document.getElementById(id)?.textContent).join(" "));
      if (text) return text;
    }
    const label = words(e.getAttribute("aria-label"));
    if (label) return label;
    if (e.labels?.length) {
      const text = [...e.labels].map((l) => {
        const copy = l.cloneNode(true);
        copy.querySelectorAll("select, textarea").forEach((field) => field.remove());
        return copy.textContent;
      });
      return words(text.join(" "));
    }
    if (e.localName === "input" && ["submit", "button", "reset"].includes(e.type)) return words(e.value) || e.type;
    const own = ["input", "select", "textarea"].includes(e.localName) ? "" : words(e.textContent);
    return own || words(e.querySelector("img[alt], svg title")?.getAttribute?.("alt")) ||
      words(e.getAttribute("title") || e.getAttribute("placeholder") || e.getAttribute("alt"));
  };
  const found = [];
  const refs = [];
  const walk = (root) => {
    for (const e of root.querySelectorAll("*")) {
      if (e.shadowRoot) walk(e.shadowRoot);
      const role = roleOf(e);
      if (!ACTS.has(role)) continue;
      const box = e.getBoundingClientRect();
      const style = getComputedStyle(e);
      if (!box.width || !box.height || style.visibility === "hidden") continue;
      refs.push(e);
      found.push({ ref: "e" + refs.length, role, name: nameOf(e).slice(0, 120),
        value: e.type === "password" ? "(hidden)" : String(e.value ?? "").slice(0, 200) });
    }
  };
  walk(document);
  window.__refs = refs;
  return JSON.stringify({ title: document.title, url: location.href,
    text: (document.body?.innerText || "").length, elements: found });
})()
