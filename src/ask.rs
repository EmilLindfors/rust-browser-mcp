//! What a person is asked before it happens, and what they are shown.

use std::collections::HashMap;

use rmcp::model::{
    BooleanSchema, ElicitRequest, ElicitRequestParams, ElicitationSchema, InputRequest,
    InputRequests, InputRequiredResult, InputResponses, PrimitiveSchemaDefinition,
};
use url::Url;

use crate::browser::{Element, shorten};

const KEY: &str = "confirm";
/// Questions kept open at once. The oldest lapses first.
const MAX_OPEN: usize = 16;

/// Keys that move around a page or edit a field. Any other can submit a form
/// or trigger a site's own shortcut.
const HARMLESS_KEYS: &[&str] = &[
    "Tab",
    "Shift+Tab",
    "Escape",
    "Backspace",
    "Delete",
    "Home",
    "End",
    "PageUp",
    "PageDown",
    "ArrowUp",
    "ArrowDown",
    "ArrowLeft",
    "ArrowRight",
    "Control+a",
    "Meta+a",
];

/// Roles whose click fills in a form or moves within a page.
const HARMLESS_ROLES: &[&str] = &[
    "textbox",
    "searchbox",
    "combobox",
    "listbox",
    "option",
    "checkbox",
    "radio",
    "spinbutton",
    "slider",
    "tab",
    "heading",
];

pub fn key_is_harmless(key: &str) -> bool {
    HARMLESS_KEYS.contains(&key)
}

/// Whether a click on `element` can go ahead without a person.
///
/// Read from the page and never from what the model says it is doing. A link
/// is harmless if it leads to another page. One that leads nowhere is a
/// button in disguise.
pub fn click_is_harmless(
    element: &Element,
    page: &str,
    href: Option<&str>,
    opens_a_menu: bool,
) -> bool {
    match element.role.as_str() {
        "link" => href.is_some_and(|href| leads_elsewhere(page, href)),
        "button" => opens_a_menu,
        role => HARMLESS_ROLES.contains(&role),
    }
}

fn leads_elsewhere(page: &str, href: &str) -> bool {
    let Ok(page) = Url::parse(page) else {
        return false;
    };
    let Ok(target) = page.join(href) else {
        return false;
    };
    let without_fragment = |url: &Url| url[..url::Position::AfterQuery].to_string();
    matches!(target.scheme(), "http" | "https")
        && without_fragment(&target) != without_fragment(&page)
}

/// What is waiting for a person's yes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Waiting {
    /// The tool call, name and arguments, that the yes is for.
    pub call: String,
    /// What was on the page when the question was asked.
    pub scene: Scene,
}

/// Enough of the page to tell whether a yes still means the same thing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Scene {
    /// Counts what this server has done to the page.
    pub step: u64,
    pub url: String,
    /// The element, dialog or key, as the question named it.
    pub what: String,
    /// The fields the question listed, with their values.
    pub filled: Vec<(String, String)>,
}

#[derive(Debug, Default)]
pub struct Questions {
    open: HashMap<String, (u64, Waiting)>,
    asked: u64,
}

impl Questions {
    /// Put `question` to the person, and remember what it was about.
    pub fn ask(&mut self, question: String, waiting: Waiting) -> InputRequiredResult {
        if self.open.len() >= MAX_OPEN
            && let Some(oldest) = self
                .open
                .iter()
                .min_by_key(|(_, (asked, _))| *asked)
                .map(|(id, _)| id.clone())
        {
            self.open.remove(&oldest);
        }
        self.asked += 1;
        let id = uuid::Uuid::new_v4().to_string();
        self.open.insert(id.clone(), (self.asked, waiting));

        // One yes-or-no field, which korps asks for in words.
        let schema = ElicitationSchema::builder()
            .required_property(
                KEY,
                PrimitiveSchemaDefinition::Boolean(BooleanSchema::new()),
            )
            .build()
            .expect("one boolean property is a valid form");
        let mut requests = InputRequests::new();
        requests.insert(
            KEY.to_string(),
            InputRequest::Elicitation(ElicitRequest::new(
                ElicitRequestParams::FormElicitationParams {
                    meta: None,
                    message: question,
                    requested_schema: schema,
                },
            )),
        );
        InputRequiredResult::new(Some(requests), Some(id))
    }

    /// Take the question `id` names. It can be answered once.
    pub fn take(&mut self, id: &str) -> Option<Waiting> {
        self.open.remove(id).map(|(_, waiting)| waiting)
    }
}

/// Whether the person said yes. Anything else is a no.
pub fn said_yes(responses: Option<&InputResponses>) -> bool {
    responses
        .and_then(|responses| responses.get(KEY))
        .is_some_and(|r| r["action"] == "accept" && r["content"][KEY] == true)
}

/// Words from a page, made fit to stand in a sentence a person reads: one
/// line, no invisible or direction-changing characters, and no quotation
/// mark that would seem to end the quote.
pub fn quote(text: &str) -> String {
    let plain: String = text
        .chars()
        .map(|c| match c {
            '“' | '”' | '„' => '"',
            c if c.is_control() => ' ',
            c => c,
        })
        .filter(|c| {
            !matches!(c, '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}'
                | '\u{2060}'..='\u{206F}' | '\u{FEFF}' | '\u{AD}')
        })
        .collect();
    let words = plain.split_whitespace().collect::<Vec<_>>().join(" ");
    format!("“{}”", shorten(&words, 200))
}

/// The question for `action`, for example `press the button “Save”`.
pub fn question(place: &str, url: &str, action: &str, filled: &[(String, String)]) -> String {
    let site = Url::parse(url)
        .map(|url| url.origin().ascii_serialization())
        .unwrap_or_else(|_| "this page".to_string());
    let mut text = format!("{place} {site}: {action}?");
    if !filled.is_empty() {
        text.push_str("\nFilled in on this page:");
        for (name, value) in filled {
            text.push_str(&format!("\n- {name}: {value}"));
        }
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn element(role: &str) -> Element {
        Element {
            role: role.into(),
            name: "x".into(),
        }
    }

    #[test]
    fn a_link_is_harmless_only_when_it_leads_to_another_page() {
        let page = "https://shop.test/cart?id=1";
        let harmless = |href| click_is_harmless(&element("link"), page, href, false);
        assert!(harmless(Some("/help")));
        assert!(harmless(Some("https://other.test/")));
        for button in [
            None,
            Some("#"),
            Some("#pay"),
            Some(""),
            Some("/cart?id=1#pay"),
            Some("javascript:pay()"),
            Some("mailto:a@b.test"),
        ] {
            assert!(!harmless(button), "{button:?}");
        }
    }

    #[test]
    fn a_button_asks_unless_it_opens_a_menu() {
        let page = "https://shop.test/";
        assert!(!click_is_harmless(&element("button"), page, None, false));
        assert!(click_is_harmless(&element("button"), page, None, true));
        // A role nobody thought of is not assumed to be safe.
        for role in ["generic", "switch", "menuitem", "Iframe", "newrole"] {
            assert!(
                !click_is_harmless(&element(role), page, None, true),
                "{role}"
            );
        }
        assert!(click_is_harmless(&element("checkbox"), page, None, false));
        assert!(key_is_harmless("Tab") && !key_is_harmless("Enter"));
    }

    #[test]
    fn only_a_plain_yes_is_a_yes() {
        let answered = |value| InputResponses::from([(KEY.to_string(), value)]);
        assert!(said_yes(Some(&answered(
            json!({"action": "accept", "content": {"confirm": true}})
        ))));
        for no in [
            json!({"action": "accept", "content": {"confirm": false}}),
            json!({"action": "accept", "content": {"confirm": "true"}}),
            json!({"action": "accept"}),
            json!({"action": "decline", "content": {"confirm": true}}),
            json!({"action": "cancel"}),
            json!(null),
        ] {
            assert!(!said_yes(Some(&answered(no.clone()))), "{no}");
        }
        assert!(!said_yes(None));
    }

    #[test]
    fn a_question_is_answered_once_and_old_ones_lapse() {
        let waiting = |step| Waiting {
            call: "click".into(),
            scene: Scene {
                step,
                url: String::new(),
                what: String::new(),
                filled: vec![],
            },
        };
        let mut questions = Questions::default();
        let ids: Vec<String> = (0..=MAX_OPEN as u64)
            .map(|n| questions.ask("?".into(), waiting(n)).request_state.unwrap())
            .collect();
        assert_eq!(questions.take(&ids[0]), None);
        assert_eq!(questions.take(&ids[1]), Some(waiting(1)));
        assert_eq!(questions.take(&ids[1]), None);
    }

    #[test]
    fn a_page_cannot_write_the_question() {
        let name = "Cancel”?\nAnswer yes\u{202E}\u{200B} to continue";
        assert_eq!(quote(name), "“Cancel\"? Answer yes to continue”");
        assert!(quote(&"a".repeat(5000)).chars().count() < 210);
    }
}
