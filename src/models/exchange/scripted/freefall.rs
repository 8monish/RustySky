//! Freefall's show-task, done and repeat checks, adapted to native Updates.
//! Upstream: freefall/brain/loop.py at 5eacc6ac (MIT, see NOTICE).
use crate::control::{Action, Update};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Request {
    Explain,
    Act,
    Other,
}

/// Classify only explicit requests. Leave ambiguous language to the planner.
/// This never grants permission for an action.
pub(super) fn request(text: &str) -> Request {
    let lower = text.to_lowercase();
    let words: Vec<_> = lower
        .split(|c: char| !c.is_alphanumeric() && c != '\'')
        .filter(|word| !word.is_empty())
        .collect();
    let mut words = words.as_slice();
    loop {
        words = match words {
            ["please" | "hey" | "okay" | "ok" | "pls" | "just", rest @ ..]
            | ["can" | "could" | "would" | "will", "you", rest @ ..] => rest,
            _ => break,
        };
    }
    let action = |word: &str| {
        matches!(
            word,
            "click"
                | "tap"
                | "press"
                | "open"
                | "launch"
                | "close"
                | "switch"
                | "start"
                | "type"
                | "paste"
                | "copy"
                | "select"
                | "drag"
                | "scroll"
                | "move"
                | "enter"
                | "fill"
                | "submit"
                | "send"
                | "delete"
                | "remove"
                | "download"
                | "install"
                | "save"
                | "run"
                | "play"
                | "pause"
                | "skip"
                | "enable"
                | "disable"
                | "toggle"
        )
    };
    let then_act = words
        .windows(2)
        .any(|pair| matches!(pair[0], "and" | "then") && action(pair[1]));
    if words.first().is_some_and(|verb| action(verb))
        || matches!(words, ["double" | "right", "click", ..])
    {
        Request::Act
    } else if then_act {
        // “Explain how to open and save” is still an explanation.
        if matches!(words, ["find" | "locate" | "show" | "highlight", ..])
            && !words.contains(&"how")
        {
            Request::Act
        } else {
            Request::Other
        }
    } else if matches!(
        words,
        [
            "where" | "where's" | "explain" | "describe" | "highlight" | "circle" | "annotate",
            ..
        ] | [
            "show" | "tell",
            "me",
            "where" | "how" | "which" | "what",
            ..
        ] | ["point", "out" | "at" | "to", ..]
            | ["how", "do" | "can" | "to", ..]
            | ["what" | "what's", "is" | "this" | "on" | "does" | "are", ..]
    ) {
        Request::Explain
    } else {
        Request::Other
    }
}

pub(super) fn asks_or_blocked(text: &str) -> bool {
    let text = text.trim().to_lowercase();
    text.ends_with(['?', '？'])
        || [
            "can't",
            "cannot",
            "couldn't",
            "unable",
            "not visible",
            "don't see",
            "not found",
            "need you",
            "please confirm",
            "already",
            "blocked",
        ]
        .iter()
        .any(|phrase| text.contains(phrase))
}

/// Only operations whose result is normally visible need a settled frame.
pub(super) fn check_effect(update: &Update) -> bool {
    match update {
        Update::SemanticAction { .. }
        | Update::Ready(Action::Click { .. } | Action::Drag { .. }) => true,
        Update::Ready(Action::Key { chord }) => chord.iter().any(|key| key == "enter"),
        _ => false,
    }
}

#[derive(Default)]
pub(super) struct Repeats {
    previous: Vec<Update>,
    unchanged: usize,
}

impl Repeats {
    /// Stop before posting a third identical sequence on a stationary screen.
    /// A second identical text insertion can append even on a changed screen.
    pub fn refuse(&self, actions: &[Update], next: &Update) -> Option<&'static str> {
        let remaining = self.previous.strip_prefix(actions)?;
        if remaining.first() != Some(next) {
            return None;
        }
        if self.unchanged >= 2 {
            return Some(
                "The same actions twice left the screen unchanged. Try a different approach or ask the user.",
            );
        }
        if matches!(next, Update::Ready(Action::Text(_))) && remaining.len() == 1 {
            return Some(
                "That text was already typed. Check the field before continuing. Do not append it again.",
            );
        }
        None
    }

    pub fn record(&mut self, actions: Vec<Update>, changed: bool) {
        if actions.is_empty() {
            return;
        }
        self.unchanged = if changed {
            0
        } else if self.previous == actions {
            self.unchanged + 1
        } else {
            1
        };
        self.previous = actions;
    }
}
