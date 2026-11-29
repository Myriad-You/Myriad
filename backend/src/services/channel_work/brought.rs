//! What a private message brought that is not what they said themselves:
//! words of someone else's they forwarded, and the text of files they sent.
//!
//! The message itself goes on as one text, files and all (`ChannelInput::
//! whole`): waiting for her, held while she is away, kept across a restart
//! and handed to Work just as before. What it brought rides beside it, for
//! this message only ([`BROUGHT`]), and is read where she answers it: the
//! files' text is taken out of what is kept as their message and given her
//! to read for this turn only, as on the site (`chat_attachments`), and what
//! they forwarded is kept as passed on (`sessions::PASSED`). Lost on the
//! way (a restart while it waited), the message is what it always was.

use myriad_agent_rules::channel::{ChannelAttached, ChannelInput, said_of};
use serde_json::{Value, json};

use crate::services::agent::sessions::PassedOn;

/// What one or more messages read together brought.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Brought {
    /// Words of someone else's they forwarded, as they stand in the message.
    pub passed: Vec<PassedOn>,
    /// The files they sent, read as text.
    pub attached: Vec<ChannelAttached>,
}

tokio::task_local! {
    /// What the message being taken in brought (see the module).
    pub(crate) static BROUGHT: Brought;
}

impl Brought {
    /// What `input` brought, forwarded from `forwarded` (who wrote it) when
    /// it was: then all they said in it is someone else's.
    pub(crate) fn of(input: &ChannelInput, forwarded: Option<&str>) -> Self {
        let said = input.said.trim();
        Self {
            passed: match forwarded {
                Some(from) if !said.is_empty() => vec![PassedOn {
                    text: said.to_string(),
                    from: from.to_string(),
                }],
                _ => Vec::new(),
            },
            attached: input.attached.clone(),
        }
    }

    pub(crate) fn extend(&mut self, other: Self) {
        self.passed.extend(other.passed);
        self.attached.extend(other.attached);
    }

    /// What they said of `whole` (all read together): each file's text taken
    /// out, the file named in its place.
    pub(crate) fn said(&self, whole: &str) -> String {
        said_of(whole, &self.attached)
    }

    /// `data` (the turn's `customData`) with each file's text among its
    /// `attachments`, read for this turn only (`chat_attachments::format_attached`).
    pub(crate) fn with_files(&self, data: Option<Value>) -> Option<Value> {
        let files: Vec<Value> = (self.attached.iter())
            .filter(|file| !file.text.is_empty())
            .map(|file| json!({ "name": file.name, "text": file.text }))
            .collect();
        if files.is_empty() {
            return data;
        }
        let mut data = data.unwrap_or_else(|| json!({}));
        if !data.is_object() {
            return Some(data);
        }
        match data.get_mut("attachments").and_then(Value::as_array_mut) {
            Some(attachments) => attachments.extend(files),
            None => data["attachments"] = Value::Array(files),
        }
        Some(data)
    }
}

/// What the message being taken in brought: none outside one.
pub(super) fn now() -> Brought {
    BROUGHT.try_with(Brought::clone).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use myriad_agent_rules::channel::{ChannelFileRead, ChannelFileRef, compose_channel_parts};

    fn file(name: &str) -> ChannelFileRef {
        ChannelFileRef {
            url: String::new(),
            name: name.into(),
            size: 10,
        }
    }

    /// A file's text is read by her for this turn and kept nowhere as their
    /// words: what is kept of their message names the file. What they typed
    /// stays theirs.
    #[test]
    fn a_files_text_is_hers_to_read_not_their_words() {
        let parts = compose_channel_parts(
            "这是我的简历，帮我看看",
            &[],
            &[(file("简历.md"), ChannelFileRead::Text("2019 年毕业于浙江大学".into()))],
        );
        let brought = Brought::of(&parts, None);
        assert!(brought.passed.is_empty());
        let whole = format!("在吗\n{}", parts.whole());
        assert_eq!(
            brought.said(&whole),
            "在吗\n这是我的简历，帮我看看\n\n（发来文件「简历.md」）"
        );
        let data = brought.with_files(Some(json!({"attachments": [{"url": "a.png"}]})));
        assert_eq!(
            data,
            Some(json!({"attachments": [
                {"url": "a.png"},
                {"name": "简历.md", "text": "2019 年毕业于浙江大学"},
            ]}))
        );
        let attached = crate::services::agent::chat_attachments::format_attached(data.as_ref(), 0);
        assert!(attached.contains("Attached file \"简历.md\":\n2019 年毕业于浙江大学"));
        assert_eq!(
            Brought::default().with_files(Some(json!({"x": 1}))),
            Some(json!({"x": 1}))
        );
        assert_eq!(brought.with_files(None).unwrap()["attachments"][0]["name"], "简历.md");
    }

    /// A message forwarded from someone else is all theirs who wrote it; one
    /// they typed is theirs.
    #[test]
    fn a_forward_is_passed_on_whole() {
        let parts = compose_channel_parts(" 下周三我去上海看你小姨 ", &[], &[]);
        assert_eq!(
            Brought::of(&parts, Some("妈妈")).passed,
            [PassedOn {
                text: "下周三我去上海看你小姨".into(),
                from: "妈妈".into(),
            }]
        );
        assert!(Brought::of(&parts, None).passed.is_empty());
        let empty = compose_channel_parts("", &[], &[]);
        assert!(Brought::of(&empty, Some("妈妈")).passed.is_empty());
    }
}
