//! Recognizes exact local commands and hands their updates to the control gate.
//! Shortcut phrases adapted from Freefall's src/freefall/instant.py (MIT).
use url::Url;

use super::{Action, NormPoint, Target, Update};
use crate::desktop::WindowInfo;

pub(super) fn parse(text: &str) -> Option<Update> {
    let text = text.trim();
    if text.is_empty() || text.chars().count() > 80 {
        return None;
    }
    let lower = text.to_ascii_lowercase();
    if [" and ", " then ", "然后", "接着", "并且", ";", "，", ","]
        .iter()
        .any(|connector| lower.contains(connector))
    {
        return None;
    }
    if lower.starts_with("open ")
        && let Some(url) = open_url(text["open ".len()..].trim())
    {
        return Some(url);
    }

    let phrase = lower.split_ascii_whitespace().collect::<Vec<_>>().join(" ");
    let phrase = phrase.trim_end_matches(['.', '!', '。', '！']);
    if let Some(name) = phrase
        .strip_prefix("open ")
        .or_else(|| phrase.strip_prefix("launch "))
    {
        let target = application(name)?;
        return Some(Update::SemanticAction {
            intent: "launch_app".into(),
            target: target.into(),
            expected_effect: "The app opens".into(),
        });
    }
    let action = match phrase {
        "clear" | "clear screen" | "clear annotations" | "clear overlay" | "clear highlights"
        | "clear drawings" | "remove annotations" | "清除标注" | "清空标注" => {
            Action::Clear
        }
        _ => Action::Scroll {
            target: Target::Point(NormPoint { x: 0.5, y: 0.5 }),
            delta: scroll_delta(phrase)?,
        },
    };
    Some(Update::Ready(action))
}

// Only pass known launcher names. An arbitrary filename, argument list or
// fragment of a longer request never becomes an instant launch.
fn application(name: &str) -> Option<&'static str> {
    Some(match name {
        "notepad" if cfg!(windows) => "Notepad",
        "file explorer" if cfg!(windows) => "explorer",
        "calculator" | "calc" if cfg!(windows) => "calc",
        "safari" if cfg!(target_os = "macos") => "Safari",
        "textedit" if cfg!(target_os = "macos") => "TextEdit",
        "finder" if cfg!(target_os = "macos") => "Finder",
        "calculator" if cfg!(target_os = "macos") => "Calculator",
        "chrome" | "google chrome" if cfg!(target_os = "linux") => "google-chrome",
        "firefox" | "mozilla firefox" if cfg!(target_os = "linux") => "firefox",
        "chrome" | "google chrome" => "Google Chrome",
        "edge" | "microsoft edge" if cfg!(windows) || cfg!(target_os = "macos") => "Microsoft Edge",
        "firefox" | "mozilla firefox" => "Firefox",
        _ => return None,
    })
}

pub(super) fn parse_browser(text: &str, active_window: Option<&WindowInfo>) -> Option<Update> {
    if !is_browser(active_window) {
        return None;
    }
    browser_shortcut(text)
}

/// Preflight without capturing a window. Execution still requires live focus.
pub(super) fn browser_candidate(text: &str) -> bool {
    browser_shortcut(text).is_some()
}

fn browser_shortcut(text: &str) -> Option<Update> {
    if text.trim().chars().count() > 80 {
        return None;
    }
    let phrase = text
        .to_ascii_lowercase()
        .split_ascii_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    let (modifier, back, forward) = crate::desktop::BROWSER_SHORTCUTS;
    let keys: &[&str] = match phrase.trim_end_matches(['.', '!', '。', '！']) {
        "next tab" | "switch to the next tab" | "下一个标签页" => &["Ctrl", "Tab"],
        "previous tab" | "prev tab" | "switch to the previous tab" | "上一个标签页" => {
            &["Ctrl", "Shift", "Tab"]
        }
        "new tab" | "open a new tab" | "open new tab" => &[modifier, "t"],
        "zoom in" => &[modifier, "="],
        "zoom out" => &[modifier, "-"],
        "select all" | "全选" => &[modifier, "a"],
        "reload" | "refresh" | "refresh the page" | "reload this page" | "刷新" | "刷新页面"
        | "重新加载" => &[modifier, "r"],
        "back" | "go back" | "go back a page" | "后退" | "返回上一页" => &back,
        "forward" | "go forward" | "前进" => &forward,
        "find" | "open the find bar" | "find on this page" | "查找" | "页内查找" => {
            &[modifier, "f"]
        }
        _ => return None,
    };
    let chord = keys.iter().map(|key| (*key).to_owned()).collect();
    Some(Update::Ready(Action::Key { chord }))
}

fn open_url(target: &str) -> Option<Update> {
    if target.starts_with('-') || target.contains(|c: char| c.is_whitespace() || c.is_control()) {
        return None;
    }
    let url = Url::parse(target).ok()?;
    (matches!(url.scheme(), "http" | "https") && url.has_host()).then(|| Update::SemanticAction {
        intent: "open_url".into(),
        target: target.into(),
        expected_effect: "Open URL".into(),
    })
}

fn scroll_delta(phrase: &str) -> Option<i32> {
    // The desktop backends use positive for up (X11 button 4) and negative
    // for down (X11 button 5).
    match phrase {
        "scroll up" | "向上滚" => Some(3),
        "scroll down" | "向下滚" => Some(-3),
        "page up" | "scroll up a page" | "scroll up one page" => Some(8),
        "scroll up half a page" => Some(4),
        "page down" | "scroll down a page" | "scroll down one page" => Some(-8),
        "scroll down half a page" => Some(-4),
        _ => {
            let (direction, count) = phrase.strip_prefix("scroll ")?.split_once(' ')?;
            let sign = match direction {
                "up" => 1,
                "down" => -1,
                _ => return None,
            };
            if !count.bytes().all(|c| c.is_ascii_digit()) {
                return None;
            }
            let steps = count.bytes().fold(0, |steps, digit| {
                (steps * 10 + i32::from(digit - b'0')).min(20)
            });
            (steps > 0).then_some(sign * steps)
        }
    }
}

pub(super) fn is_browser(window: Option<&WindowInfo>) -> bool {
    const NAMES: &[&str] = &[
        "firefox", "chrome", "chromium", "brave", "safari", "vivaldi", "opera",
    ];
    const TITLE_EXACT: &[&str] = &[
        "firefox",
        "mozilla firefox",
        "google chrome",
        "chromium",
        "brave",
        "safari",
        "vivaldi",
        "opera",
        "microsoft edge",
    ];
    const TITLE_BROWSERS: &[&str] = &[
        "google chrome",
        "chrome",
        "chromium",
        "mozilla firefox",
        "firefox",
        "brave",
        "microsoft edge",
        "edge",
        "vivaldi",
        "opera",
        "safari",
    ];
    let Some(window) = window else { return false };
    let boundary = |c: char| !c.is_alphanumeric();
    let app = window
        .app
        .as_deref()
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase();
    // Windows reports window classes here. Electron shares Chromium's classes.
    let generic = app.starts_with("chrome_widgetwin_")
        || matches!(
            app.as_str(),
            "chrome_renderwidgethosthwnd" | "mozillawindowclass"
        );
    if !app.is_empty() && !generic {
        // Hyphenated app IDs such as google-chrome and microsoft-edge split into tokens.
        return app
            .split(boundary)
            .any(|token| NAMES.contains(&token) || matches!(token, "msedge" | "edge" | "arc"));
    }
    let title = window.title.trim().to_ascii_lowercase();
    TITLE_EXACT.contains(&title.as_str())
        || TITLE_BROWSERS.iter().any(|browser| {
            title.ends_with(&format!(" - {browser}"))
                || title.ends_with(&format!(" — {browser}"))
                || title.ends_with(&format!(" | {browser}"))
                || title.ends_with(&format!(" ({browser})"))
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::control::{ControlValidation, gate};

    #[test]
    fn exact_clear_and_scroll_phrases_follow_the_desktop_scroll_sign() {
        for text in [
            "clear",
            "  CLEAR\t SCREEN!  ",
            "clear annotations.",
            "clear overlay",
            "clear highlights",
            "clear drawings",
            "remove annotations",
            "清除标注。",
            "清空标注！",
        ] {
            assert_eq!(parse(text), Some(Update::Ready(Action::Clear)), "{text}");
        }
        for (text, delta) in [
            ("scroll up", 3),
            ("向上滚", 3),
            ("scroll up 5", 5),
            ("scroll up 100000000000000000000", 20),
            ("page up", 8),
            ("scroll up one page", 8),
            ("scroll up half a page", 4),
            ("scroll down", -3),
            ("向下滚", -3),
            ("scroll down 25", -20),
            ("page down", -8),
            ("scroll down a page", -8),
            ("scroll down half a page", -4),
        ] {
            assert_eq!(
                parse(text),
                Some(Update::Ready(Action::Scroll {
                    target: Target::Point(NormPoint { x: 0.5, y: 0.5 }),
                    delta,
                })),
                "{text}"
            );
        }
    }

    #[test]
    fn rejects_composite_and_unrecognized_commands() {
        for text in [
            "",
            "   ",
            "clear screen AND scroll up",
            "clear THEN next tab",
            "清除标注然后向上滚",
            "清除标注接着向上滚",
            "清除标注并且向上滚",
            "clear;scroll down",
            "clear,scroll down",
            "清除标注，向上滚",
            "scroll down 0",
            "scroll up -5",
            "scroll down 3 pages",
            "click here",
            "type hello",
            "again",
            "open terminal",
            "open notepad and type hello",
            "open notepad.exe",
            "open notepad --help",
            "open cmd",
            "open powershell",
            "open calculator?",
            "launch https://example.com",
            "launch chrome --incognito",
            "open a new tab",
            "how do I open chrome",
            r"open C:\Apps\firefox.exe",
        ] {
            assert_eq!(parse(text), None, "{text}");
        }
        let long = format!("open https://example.com/{}", "界".repeat(60));
        assert_eq!(parse(&long), None);
    }

    #[test]
    fn shortcuts_request_a_normal_desktop_launch() {
        for (phrase, name) in [
            (" Open   Chrome! ", application("chrome").unwrap()),
            ("launch Firefox", application("firefox").unwrap()),
            #[cfg(windows)]
            ("open Notepad", "Notepad"),
            #[cfg(windows)]
            ("open Calculator", "calc"),
            #[cfg(windows)]
            ("open File Explorer", "explorer"),
            #[cfg(target_os = "macos")]
            ("open TextEdit", "TextEdit"),
        ] {
            let update = parse(phrase).unwrap();
            ControlValidation::update(&update).unwrap();
            assert_eq!(gate::effect(&update), gate::Effect::DesktopInput);
            assert!(
                matches!(update, Update::SemanticAction { intent, target, .. }
                if intent == "launch_app" && target == name)
            );
        }
    }

    #[test]
    fn tab_switching_requires_a_browser_name_or_token() {
        let window = |app: &str, title: &str| WindowInfo {
            editable: None,
            id: String::new(),
            title: title.into(),
            app: Some(app.into()),
            bounds: None,
        };
        let firefox = window("FireFox", "Inbox");
        let chrome = window("org.chromium.Chromium", "Draft");
        let safari = window("", "Inbox (Safari)");
        let editor = window("Editor", "Knowledge");
        let next = Some(Update::Ready(Action::Key {
            chord: vec!["Ctrl".into(), "Tab".into()],
        }));
        let previous = Some(Update::Ready(Action::Key {
            chord: vec!["Ctrl".into(), "Shift".into(), "Tab".into()],
        }));
        for app in [
            "Chrome_WidgetWin_1",
            "chrome_widgetwin_0",
            "Chrome_WidgetWin_2",
            "Chrome_RenderWidgetHostHWND",
        ] {
            assert_eq!(
                parse_browser(
                    "next tab",
                    Some(&window(app, "main.rs — Visual Studio Code"))
                ),
                None
            );
            for title in ["Inbox — Google Chrome", "Inbox — Microsoft Edge"] {
                assert_eq!(parse_browser("next tab", Some(&window(app, title))), next);
            }
        }
        assert_eq!(
            parse_browser(
                "next tab",
                Some(&window("MozillaWindowClass", "Docs — Mozilla Firefox"))
            ),
            next
        );
        assert_eq!(
            parse_browser("next tab", Some(&window("MozillaWindowClass", "Notes"))),
            None
        );
        assert_eq!(parse_browser("next tab", Some(&firefox)), next);
        assert_eq!(parse_browser("下一个标签页", Some(&chrome)), next);
        for text in ["previous tab", "prev tab", "上一个标签页"] {
            assert_eq!(parse_browser(text, Some(&safari)), previous);
        }
        assert_eq!(parse_browser("next tab", Some(&editor)), None);
        assert_eq!(parse_browser("next tab", None), None);
        assert_eq!(parse("next tab"), None);
        for w in [
            window("Editor", "Google Chrome"),
            window("", "Edge Case Handling — VS Code"),
            window("", "Arc"),
            window("", "Microsoft Edgeware"),
            window("", "firefox-notes.md"),
        ] {
            assert_eq!(parse_browser("next tab", Some(&w)), None);
        }
        assert_eq!(
            parse_browser("NEXT TAB!", Some(&window("", "Inbox — Microsoft Edge"))),
            next
        );
    }

    #[test]
    fn opens_only_a_single_http_url_and_preserves_its_spelling() {
        for target in ["https://example.com/Mixed?q=2", "http://localhost:8080"] {
            assert_eq!(
                parse(&format!("  OpEn  {target}  ")),
                Some(Update::SemanticAction {
                    intent: "open_url".into(),
                    target: target.into(),
                    expected_effect: "Open URL".into(),
                })
            );
        }
        for text in [
            "open ",
            "open example.com",
            "open https://",
            "open -https://example.com",
            "open ftp://example.com/",
            "open file:///tmp/example",
            "open https://example.com/ next please",
            "open https://exam\tple.com",
            "open https://example.com/\0abc",
        ] {
            assert_eq!(parse(text), None, "{text:?}");
        }
    }

    #[test]
    fn browser_shortcuts_are_exact_and_require_browser_focus() {
        let mut window = WindowInfo {
            editable: None,
            id: String::new(),
            title: "Inbox".into(),
            app: Some("Firefox".into()),
            bounds: None,
        };
        for text in [
            "select all and press delete",
            "find foo",
            "find on this page and type xyz",
            "open a new tab then go to example.com",
            "zoom in twice",
            "全选然后删除",
            "刷新并提交",
        ] {
            assert_eq!(parse_browser(text, Some(&window)), None, "{text}");
            assert!(!browser_candidate(text));
        }
        let modifier = crate::desktop::BROWSER_SHORTCUTS.0;
        for (text, key) in [
            ("open a new tab", "t"),
            ("new tab", "t"),
            ("zoom in", "="),
            ("zoom out", "-"),
            ("open the find bar", "f"),
            ("refresh the page", "r"),
        ] {
            assert!(browser_candidate(text));
            let update = parse_browser(text, Some(&window)).unwrap();
            ControlValidation::update(&update).unwrap();
            assert_eq!(gate::effect(&update), gate::Effect::DesktopInput);
            assert_eq!(
                update,
                Update::Ready(Action::Key {
                    chord: vec![modifier.into(), key.into()]
                })
            );
        }
        assert_eq!(
            parse_browser("  SELECT   ALL！ ", Some(&window)),
            parse_browser("全选", Some(&window))
        );
        window.app = Some("Editor".into());
        for text in [
            "select all",
            "刷新",
            "back",
            "forward",
            "查找",
            "new tab",
            "zoom in",
        ] {
            assert_eq!(parse_browser(text, Some(&window)), None);
            assert_eq!(parse_browser(text, None), None);
        }
    }
}
