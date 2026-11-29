//! What a private message brought that is not what they said themselves:
//! words of someone else's they forwarded, and the text of files they sent.
//!
//! A message goes on as one text, files and all (`ChannelInput::whole`),
//! as before: waiting for her, held while she is away, lent to her mind on a
//! PC, kept across a restart and handed to Work. Beside it rides where in
//! that text each file and each forward stands ([`Words`]), recorded when it
//! was composed and moved along as messages are read together; nothing is
//! ever found again by looking for its words. Where she answers it, the
//! files' text is taken out of what is kept as their message and given her
//! to read for this turn only, as on the site (`chat_attachments`), and what
//! they forwarded is kept as passed on (`sessions::PASSED`).

use myriad_agent_rules::channel::{ChannelAttached, ChannelInput};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::services::agent::sessions::PassedOn;

/// Files whose text she reads in one turn, at most
/// (`chat_attachments::CHANNEL_FILES_READ`): one past them is named to her as
/// not read, so she can say so and they can send it again. No file's text is
/// ever kept as their words.
pub(crate) const FILES_SHOWN: usize = crate::services::agent::chat_attachments::CHANNEL_FILES_READ;

/// One or more messages as they are read together, and where in them what
/// they brought stands (byte ranges of `whole`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Words {
    /// All of it: what they said, each file with its text.
    pub whole: String,
    #[serde(default)]
    files: Vec<File>,
    #[serde(default)]
    passed: Vec<Passed>,
}

/// A file read as text, where its block stands (`ChannelAttached::block`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct File {
    start: usize,
    end: usize,
    name: String,
    text: String,
}

/// Words of someone else's they forwarded, where they stand, and whom from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Passed {
    start: usize,
    end: usize,
    from: String,
}

tokio::task_local! {
    /// The message being taken in, with what it brought (see the module).
    pub(crate) static WORDS: Words;
}

/// What is kept of their message, and what of it she reads apart.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Said {
    /// Their message as kept: each file she reads named in its place.
    pub text: String,
    /// What of `text` they passed on, where it stands.
    pub passed: Vec<PassedOn>,
    /// The files she reads for this turn.
    pub files: Vec<ChannelAttached>,
    /// The names of those past what she reads in one turn: not read.
    pub unread: Vec<String>,
}

impl Words {
    /// A text that brought nothing.
    pub(crate) fn plain(text: &str) -> Self {
        Self {
            whole: text.to_string(),
            ..Self::default()
        }
    }

    /// A message composed in its parts (`compose_channel_parts`), forwarded
    /// from `forwarded` (who wrote it) when it was: then all of it is someone
    /// else's.
    pub(crate) fn of(input: &ChannelInput, forwarded: Option<&str>) -> Self {
        let whole = input.whole();
        let files = (input.attached_at().into_iter())
            .zip(&input.attached)
            .map(|(at, file)| File {
                start: at.start,
                end: at.end,
                name: file.name.clone(),
                text: file.text.clone(),
            })
            .collect();
        let passed = match forwarded {
            Some(from) if !whole.trim().is_empty() => vec![Passed {
                start: 0,
                end: whole.len(),
                from: from.to_string(),
            }],
            _ => Vec::new(),
        };
        Self {
            whole,
            files,
            passed,
        }
    }

    /// What the message being taken in brought, when it is `text`: else
    /// nothing (one taken back after a restart from before this was kept,
    /// or an answer to a button).
    pub(crate) fn now(text: &str) -> Self {
        WORDS
            .try_with(|words| words.clone())
            .ok()
            .filter(|words| words.whole == text)
            .unwrap_or_else(|| Self::plain(text))
    }

    /// Whether any of it is someone else's words they passed on.
    pub(crate) fn passes_on(&self) -> bool {
        !self.passed.is_empty()
    }

    /// The channel command it is, when they typed one themselves: a message
    /// forwarded from someone else that reads like one ('停止', 'new') is not.
    pub(crate) fn command(&self) -> Option<myriad_agent_rules::channel::ChannelCommand> {
        if self.passes_on() {
            return None;
        }
        myriad_agent_rules::channel::parse_channel_command(&self.whole)
    }

    /// Only where it holds: a range on characters of `whole`, in order and
    /// apart, and a file whose block stands there. Kept outside a turn (held,
    /// waiting), what no longer holds is let go, never read wrong.
    fn checked(mut self) -> Self {
        let whole = &self.whole;
        let on = |start: usize, end: usize| {
            start < end
                && end <= whole.len()
                && whole.is_char_boundary(start)
                && whole.is_char_boundary(end)
        };
        let mut at = 0;
        self.files.retain(|file| {
            let ok = file.start >= at
                && on(file.start, file.end)
                && whole[file.start..file.end] == block(file);
            if ok {
                at = file.end;
            }
            ok
        });
        let mut at = 0;
        self.passed.retain(|one| {
            let ok = one.start >= at && on(one.start, one.end);
            if ok {
                at = one.end;
            }
            ok
        });
        self
    }

    /// Messages read together, as every reading of a chat joins them: each
    /// trimmed, those with nothing in them left out, one a line.
    pub(crate) fn join(all: impl IntoIterator<Item = Words>) -> Self {
        let mut out = Self::default();
        for one in all {
            let one = one.checked();
            let trimmed = one.whole.trim();
            if trimmed.is_empty() {
                continue;
            }
            let lead = one.whole.len() - one.whole.trim_start().len();
            let tail = lead + trimmed.len();
            if !out.whole.is_empty() {
                out.whole.push('\n');
            }
            let base = out.whole.len();
            out.whole.push_str(trimmed);
            let moved = |at: usize| base + at - lead;
            out.files.extend(
                (one.files.into_iter())
                    .filter(|file| file.start >= lead && file.end <= tail)
                    .map(|file| File {
                        start: moved(file.start),
                        end: moved(file.end),
                        ..file
                    }),
            );
            out.passed.extend(one.passed.into_iter().filter_map(|one| {
                let (start, end) = (one.start.max(lead), one.end.min(tail));
                (start < end).then(|| Passed {
                    start: moved(start),
                    end: moved(end),
                    ..one
                })
            }));
        }
        out
    }

    /// What is kept as their message: every file named in its place, its
    /// text taken out (read by her, the first [`FILES_SHOWN`] with text, or
    /// named to her as not read); and where what they passed on is in it.
    pub(crate) fn said(&self) -> Said {
        let words = self.clone().checked();
        let mut said = Said::default();
        // Where `whole` and `text` stand alike after each file taken out.
        let mut moved: Vec<(usize, usize)> = Vec::new();
        let mut at = 0;
        for file in &words.files {
            said.text.push_str(&words.whole[at..file.start]);
            let attached = ChannelAttached {
                name: file.name.clone(),
                text: file.text.clone(),
            };
            said.text.push_str(&attached.named());
            moved.push((file.end, said.text.len()));
            if !file.text.is_empty() {
                if said.files.len() < FILES_SHOWN {
                    said.files.push(attached);
                } else {
                    said.unread.push(attached.name);
                }
            }
            at = file.end;
        }
        said.text.push_str(&words.whole[at..]);
        let place = |at: usize| {
            let (whole, text) = (moved.iter())
                .rev()
                .find(|(whole, _)| *whole <= at)
                .copied()
                .unwrap_or((0, 0));
            text + at - whole
        };
        said.passed = (words.passed.iter())
            .map(|one| PassedOn {
                from: one.from.clone(),
                start: place(one.start),
                end: place(one.end),
            })
            .collect();
        said
    }

    /// As kept outside a turn (`agent_channel_held.images`, a lend, a
    /// restart): nothing when it brought nothing.
    pub(crate) fn kept(&self) -> Option<Value> {
        (!self.files.is_empty() || !self.passed.is_empty())
            .then(|| serde_json::to_value(self).ok())
            .flatten()
    }

    /// Kept as [`Self::kept`], back for `text`: what no longer holds is let
    /// go, and one kept for another text brings nothing.
    pub(crate) fn from_kept(text: &str, kept: Option<&Value>) -> Self {
        kept.cloned()
            .and_then(|kept| serde_json::from_value::<Self>(kept).ok())
            .filter(|words| words.whole == text)
            .map(Self::checked)
            .unwrap_or_else(|| Self::plain(text))
    }
}

fn block(file: &File) -> String {
    ChannelAttached {
        name: file.name.clone(),
        text: file.text.clone(),
    }
    .block()
}

impl Said {
    /// `data` (the turn's `customData`) with each file she reads, and the
    /// names of those she does not (`channelFiles`, `channelFilesUnread`),
    /// for this turn only (`chat_attachments::format_attached`).
    pub(crate) fn with_files(&self, data: Option<Value>) -> Option<Value> {
        if self.files.is_empty() && self.unread.is_empty() {
            return data;
        }
        let mut data = data.unwrap_or_else(|| json!({}));
        if !data.is_object() {
            return Some(data);
        }
        data["channelFiles"] = (self.files.iter())
            .map(|file| json!({ "name": file.name, "text": file.text }))
            .collect();
        if !self.unread.is_empty() {
            data["channelFilesUnread"] = json!(self.unread);
        }
        Some(data)
    }
}

#[cfg(test)]
#[path = "brought_tests.rs"]
mod tests;
