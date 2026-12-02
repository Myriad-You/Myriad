use super::*;
use myriad_agent_rules::channel::{ChannelFileRead, ChannelFileRef, compose_channel_parts};

fn file(name: &str) -> ChannelFileRef {
    ChannelFileRef {
        url: String::new(),
        name: name.into(),
        size: 10,
    }
}

fn text_file(name: &str, text: &str) -> (ChannelFileRef, ChannelFileRead) {
    (file(name), ChannelFileRead::Text(text.into()))
}

fn passed_of(said: &Said) -> Vec<&str> {
    (said.passed.iter())
        .map(|one| &said.text[one.start..one.end])
        .collect()
}

/// A file's text is read by her for this turn and kept nowhere as their
/// words: what is kept of their message names the file. What they typed
/// stays theirs.
#[test]
fn a_files_text_is_hers_to_read_not_their_words() {
    let parts = compose_channel_parts(
        "这是我的简历，帮我看看",
        &[],
        &[text_file("简历.md", "2019 年毕业于浙江大学")],
    );
    let words = Words::of(&parts, None);
    assert!(!words.passes_on());
    let said = Words::join([Words::plain("在吗"), words]).said();
    assert_eq!(said.text, "在吗\n这是我的简历，帮我看看\n\n（发来文件「简历.md」）");
    assert!(said.passed.is_empty());
    let data = said.with_files(Some(json!({"attachments": [{"url": "a.png"}]})));
    assert_eq!(
        data,
        Some(json!({
            "attachments": [{"url": "a.png"}],
            "channelFiles": [{"name": "简历.md", "text": "2019 年毕业于浙江大学"}],
        }))
    );
    let attached = crate::services::agent::chat_attachments::format_attached(data.as_ref(), 0);
    assert!(attached.contains("Attached file \"简历.md\":\n2019 年毕业于浙江大学"));
    assert_eq!(Said::default().with_files(Some(json!({"x": 1}))), Some(json!({"x": 1})));
}

/// No file's text is ever kept as their words. Five files sent as five
/// messages read together are all read; past what she reads in one turn,
/// a file is named to her as not read, and still kept only by its name.
#[test]
fn every_files_text_is_out_of_their_words() {
    let message = |n: usize| {
        let file = text_file(&format!("{n}.txt"), &format!("第{n}份"));
        Words::of(&compose_channel_parts("", &[], &[file]), None)
    };
    let said = Words::join((1..=5).map(message)).said();
    assert_eq!(said.files.len(), 5);
    assert!(said.unread.is_empty());
    assert!((1..=5).all(|n| !said.text.contains(&format!("第{n}份"))), "{}", said.text);
    let attached = crate::services::agent::chat_attachments::format_attached(said.with_files(None).as_ref(), 0);
    assert!((1..=5).all(|n| attached.contains(&format!("第{n}份"))), "{attached}");
    // More than she reads at once.
    let many = FILES_SHOWN + 2;
    let said = Words::join((1..=many).map(message)).said();
    assert_eq!(said.files.len(), FILES_SHOWN);
    assert_eq!(said.unread, [format!("{}.txt", FILES_SHOWN + 1), format!("{many}.txt")]);
    assert!((1..=many).all(|n| !said.text.contains(&format!("第{n}份"))));
    assert!(said.text.contains(&format!("（发来文件「{many}.txt」）")));
    let attached = crate::services::agent::chat_attachments::format_attached(said.with_files(None).as_ref(), 0);
    assert!(attached.contains(&format!("第{FILES_SHOWN}份")));
    assert!(!attached.contains(&format!("第{many}份")));
    assert!(attached.contains("could not read") && attached.contains(&format!("\"{many}.txt\"")));
}

/// What they forward is passed on where it was put: their comment beside it
/// that says the same words stays theirs, whichever came first.
#[test]
fn a_forward_is_passed_on_where_it_was_put() {
    let forward = || Words::of(&compose_channel_parts("明天不来了", &[], &[]), Some("妈妈"));
    let comment = Words::plain("她说明天不来了，你怎么看");
    let said = Words::join([comment.clone(), forward()]).said();
    assert_eq!(said.text, "她说明天不来了，你怎么看\n明天不来了");
    assert_eq!(passed_of(&said), ["明天不来了"]);
    assert_eq!(said.passed[0].start, "她说明天不来了，你怎么看\n".len());
    assert_eq!(said.passed[0].from, "妈妈");
    let said = Words::join([forward(), comment]).said();
    assert_eq!(said.passed[0].start, 0);
    assert_eq!(passed_of(&said), ["明天不来了"]);
    // One with nothing in it passes on nothing.
    assert!(!Words::of(&compose_channel_parts(" ", &[], &[]), Some("妈妈")).passes_on());
}

/// A forward with a file in it: the file is read apart, and what is passed
/// on is the forward as it is kept, the file named in it.
#[test]
fn a_forward_with_a_file_is_passed_on_as_kept() {
    let parts = compose_channel_parts("看这个", &[], &[text_file("a.txt", "通知全文")]);
    let said = Words::join([Words::plain("我妈发的"), Words::of(&parts, Some("妈妈"))]).said();
    assert_eq!(said.text, "我妈发的\n看这个\n\n（发来文件「a.txt」）");
    assert_eq!(passed_of(&said), ["看这个\n\n（发来文件「a.txt」）"]);
    assert_eq!(said.files.len(), 1);
}

/// Kept outside a turn and back, it is as it was; kept for another text, or
/// no longer standing where it was, it brings nothing and is read plain.
#[test]
fn what_was_kept_comes_back_only_where_it_holds() {
    let parts = compose_channel_parts("看这个", &[], &[text_file("a.txt", "通知全文")]);
    let words = Words::of(&parts, Some("妈妈"));
    let kept = words.kept();
    assert!(kept.is_some());
    assert_eq!(Words::from_kept(&words.whole, kept.as_ref()), words);
    assert_eq!(Words::from_kept("别的", kept.as_ref()), Words::plain("别的"));
    assert_eq!(Words::plain("你好").kept(), None);
    let mut broken = kept.unwrap();
    broken["passed"][0]["end"] = json!(1);
    broken["files"][0]["start"] = json!(0);
    let back = Words::from_kept(&words.whole, Some(&broken));
    assert!(!back.passes_on());
    assert_eq!(back.said().text, words.whole);
}

/// A message is the one being taken in only when it is: else it brings
/// nothing.
#[test]
fn only_the_message_being_taken_in_brings_anything() {
    let forward = Words::of(&compose_channel_parts("转发的", &[], &[]), Some("妈妈"));
    assert!(WORDS.sync_scope(forward.clone(), || Words::now("转发的")).passes_on());
    assert!(!WORDS.sync_scope(forward, || Words::now("别的")).passes_on());
    assert!(!Words::now("转发的").passes_on());
}

/// A command is what they typed themselves: a forward that reads like one
/// ('停止', which stops their Work, '新对话') is none.
#[test]
fn a_forward_is_never_a_command() {
    for said in ["停止", "stop", "新对话", "new"] {
        assert!(Words::plain(said).command().is_some(), "{said}");
        let forward = Words::of(&compose_channel_parts(said, &[], &[]), Some("妈妈"));
        assert!(forward.command().is_none(), "{said}");
    }
}
