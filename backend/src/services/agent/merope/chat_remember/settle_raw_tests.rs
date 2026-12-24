use super::*;

fn at(minute: i64) -> chrono::DateTime<chrono::FixedOffset> {
    chrono::DateTime::from_timestamp(1_700_000_000 + minute * 60, 0)
        .unwrap()
        .fixed_offset()
}

fn line(id: i32, theirs: bool, minute: i64) -> Spoken {
    Spoken {
        id,
        theirs,
        text: format!("第{id}句，说了点什么"),
        at: at(minute),
        gone: false,
        in_game: false,
        passed: Vec::new(),
    }
}

/// What came after the stretch's last line of theirs and her answer to it
/// is the next stretch's: gone over with it, not twice.
#[test]
fn a_stretch_ends_with_her_answer_to_its_last_line() {
    let lines = vec![
        line(1, true, 0),
        line(2, false, 0),
        line(3, true, 1),
        line(4, false, 1),
        line(5, true, 2),
        line(6, false, 2),
    ];
    let ids = |lines: Vec<Spoken>| lines.into_iter().map(|line| line.id).collect::<Vec<_>>();
    assert_eq!(ids(up_to(lines.clone(), at(1))), [1, 2, 3, 4]);
    assert_eq!(ids(up_to(lines.clone(), at(2))), [1, 2, 3, 4, 5, 6]);
    assert_eq!(ids(up_to(lines, at(0))), [1, 2]);
}

#[test]
fn a_long_stretch_is_gone_over_twelve_of_their_lines_at_a_time() {
    let lines: Vec<Spoken> = (0..30)
        .map(|index| line(index + 1, index % 2 == 0, index as i64))
        .collect();
    // Their 13th line is the 25th line: the first pass ends before it.
    assert_eq!(this_pass(&lines), 0..24);
    assert_eq!(this_pass(&lines[..10]), 0..10);
}

#[test]
fn lines_gone_over_are_shown_as_context_only_and_a_pass_starts_two_before() {
    let mut lines: Vec<Spoken> = (0..6)
        .map(|index| line(index + 1, index % 2 == 0, index as i64))
        .collect();
    for line in &mut lines[..4] {
        line.gone = true;
    }
    // Two lines gone over before the first not gone over, then the rest.
    assert_eq!(this_pass(&lines), 2..6);
    let (at, ids) = (vec![None; lines.len()], messages_of(&lines));
    let (shown, _) = in_parts(&lines, &at, &ids);
    assert!(shown[0].before && !shown[4].before);
    // None gone over: from the first.
    for line in &mut lines {
        line.gone = false;
    }
    assert_eq!(this_pass(&lines), 0..6);
}

/// A line said a moment before the last one gone over but written after it
/// was read is looked for, and what was read is not gone over again.
#[test]
fn a_stretch_looks_back_for_lines_written_late() {
    let read = Read::default().with(&[(at(10), 10), (at(11), 11)]);
    assert!(read.has(10) && !read.has(9));
    // A stretch from minute 12 looks from two minutes before the last read.
    assert_eq!(Read::looks_from(Some(&read), at(12)), at(9));
    // With none known of, a little before it: their message is kept a
    // moment before it is noted as said.
    assert_eq!(Read::looks_from(None, at(12)), at(10));
    // A stretch from before that looks from where it begins.
    assert_eq!(Read::looks_from(Some(&read), at(5)), at(5));
    // Only lines within the slack of the last are kept.
    let later = read.with(&[(at(14), 14)]);
    assert_eq!(later.lines, [(at(14), 14)]);
}

/// What was read is kept in the job itself: a job kept by an earlier build
/// reads the same, and one kept by this is read by an earlier.
#[test]
fn what_was_read_is_kept_on_the_job_as_it_always_was() {
    let read = Read {
        partway: Some((12, 3)),
        ..Read::default().with(&[(at(1), 9), (at(0), 10), (at(0), 7)])
    };
    let kept = "{\"lines\":[[\"2023-11-14T22:13:20Z\",7],\
                [\"2023-11-14T22:13:20Z\",10],[\"2023-11-14T22:14:20Z\",9]],\
                \"partway\":[12,3]}";
    assert_eq!(serde_json::to_string(&read).unwrap(), kept);
    assert_eq!(serde_json::from_str::<Read>(kept).unwrap(), read);
    assert_eq!(
        serde_json::to_string(&Read::default()).unwrap(),
        "{\"lines\":[],\"partway\":null}"
    );
    // Kept before a pass could end within a message.
    let old = "{\"lines\":[[\"2023-11-14T22:13:20+00:00\",7]]}";
    let old: Read = serde_json::from_str(old).unwrap();
    assert_eq!((old.lines, old.partway), (vec![(at(0), 7)], None));
}

/// What came after the stretch's last line not gone over is the next
/// stretch's; a line gone over among them does not end it.
#[test]
fn a_line_gone_over_does_not_end_a_stretch() {
    let mut lines = vec![line(1, true, 0), line(2, true, 5), line(3, false, 5)];
    lines[1].gone = true;
    assert_eq!(up_to(lines, at(0)).len(), 3);
}

/// One too short to be one of a stretch ('对') begins none: it is of the
/// stretch it is said in, and what came after it is the next.
#[test]
fn a_word_too_short_to_wait_begins_no_stretch() {
    let mut lines = vec![
        line(1, true, 0),
        line(2, false, 0),
        line(3, true, 1),
        line(4, false, 1),
        line(5, true, 2),
    ];
    lines[2].text = "对".into();
    let ids: Vec<i32> = up_to(lines, at(0)).iter().map(|line| line.id).collect();
    assert_eq!(ids, [1, 2, 3, 4]);
}

fn long(id: i32) -> Spoken {
    Spoken {
        text: (0..400).map(|n| format!("第{n}件小事说给你听。")).collect(),
        ..line(id, true, 0)
    }
}

/// A long line is shown part by part, each accounted for on its own; of one
/// a pass ended within, the parts gone over are only what came before.
#[test]
fn a_long_line_is_gone_over_part_by_part() {
    let lines = vec![long(1), line(2, false, 0)];
    let none = vec![None; 2];
    let ids = messages_of(&lines);
    let (parts, of) = in_parts(&lines, &none, &ids);
    let count = raw::line_parts(&lines[0].text).len();
    assert!(count > 2);
    assert_eq!(parts.len(), count + 1);
    assert_eq!(of.iter().filter(|index| **index == 0).count(), count);
    let said: String = parts[..count].iter().map(|part| part.text).collect();
    assert_eq!(said, lines[0].text);

    let spoken = by_part(lines.clone(), Some((1, 2)));
    assert_eq!(spoken.len(), count + 1);
    let gone: Vec<bool> = spoken.iter().map(|line| line.gone).collect();
    assert!(gone[0] && gone[1] && !gone[2] && !gone[count]);
    // Each a line of its own, placed as the message it is, and once.
    let given = messages(&spoken, &spoken, None);
    assert_eq!(given.len(), 2);
    assert_eq!(given[0].1, lines[0].text);
    assert_eq!(messages(&spoken, &spoken, Some(1)).len(), 1);

    // One only a part of which they took back is not let go; all of it, it is.
    let spoken = by_part(lines, None);
    let none = vec![None; spoken.len()];
    let ids = messages_of(&spoken);
    let (parts, of) = in_parts(&spoken, &none, &ids);
    assert!(whole(&spoken, &parts, &of, &[1]).is_empty());
    let all: Vec<usize> = (0..count).collect();
    assert_eq!(whole(&spoken, &parts, &of, &all), [1]);
}

/// However long, their words are gone over.
#[test]
fn a_long_line_is_held_as_any() {
    let text = "我".repeat(2_001);
    assert_eq!(words_of(&text), Some(text.clone()));
    assert_eq!(words_of("对"), None);
}

/// Of the lines a fact is from, it is told of those that say what it quotes.
#[test]
fn a_few_words_quoted_are_of_a_line_that_says_only_them() {
    let said = |id: i32, text: &str| Spoken {
        text: text.into(),
        ..line(id, true, i64::from(id))
    };
    let lines = [
        said(1, "我周五考试，数学那门"),
        said(2, "不是"),
        said(3, "那件事不是这样的"),
        said(4, "不是。"),
    ];
    let lines: Vec<&Spoken> = lines.iter().collect();
    assert_eq!(saying("我周五考试，数学 / 不是", &lines), [1, 2, 4]);
    assert_eq!(saying("不是", &lines), [2, 4]);
    // Of no line as all it says: of the one it is in.
    assert_eq!(saying("我周五", &lines), [1]);
    assert!(saying("下周五", &lines).is_empty());
    // Each part on its own, one of them only a part of its line.
    let lines = [
        said(1, "我家养了只小狗"),
        said(2, "它今年两岁了"),
        said(3, "嗯嗯"),
    ];
    let lines: Vec<&Spoken> = lines.iter().collect();
    assert_eq!(saying("我家养了只小狗 / 两岁了", &lines), [1, 2]);
}

/// What she is told quotes `evidence` from the lines `from`.
fn quoting(evidence: &str, from: &[usize]) -> String {
    serde_json::json!({
        "lasting": [{
            "fact": "他们说的一件事",
            "evidence": evidence,
            "from": from,
            "concepts": [],
            "whenFor": [],
            "topic": {"on": "", "name": ""},
            "happened": {"from": "", "to": "", "about": false},
            "state": "",
            "open": null,
            "replaces": [],
        }],
        "tookBack": [], "letGo": [], "moment": [], "known": [],
        "said": [], "own": [], "putOnto": [],
    })
    .to_string()
}

/// How many facts quoting `evidence` across the parts `from` are kept, as
/// a pass shows `lines` to the core.
fn kept_quoting(lines: &[Spoken], evidence: &str, from: &[usize]) -> usize {
    let at: Vec<Option<String>> = lines.iter().map(|line| Some(said_at(line.at))).collect();
    let ids = messages_of(lines);
    let (parts, _) = in_parts(lines, &at, &ids);
    raw::parse_raw_settle(&quoting(evidence, from), &parts, &[], &[], 0, None)
        .unwrap()
        .settled
        .lasting
        .len()
}

/// A quote runs on from one part of a long message into the next; two
/// messages said in the same minute (the time she is shown) are two, and
/// a quote stitched from the end of one and the start of the other is not
/// taken.
#[test]
fn a_quote_runs_on_within_one_message_never_across_two_said_in_one_minute() {
    let spoken = by_part(vec![long(1)], None);
    assert!(spoken.len() > 1 && spoken.iter().all(|part| part.id == 1));
    let end: String = {
        let first: Vec<char> = spoken[0].text.chars().collect();
        first[first.len() - 6..].iter().collect()
    };
    let start: String = spoken[1].text.chars().take(6).collect();
    assert_eq!(kept_quoting(&spoken, &format!("{end}{start}"), &[0, 1]), 1);

    let said = |id: i32, text: &str| Spoken {
        text: text.into(),
        ..line(id, true, 3)
    };
    let two = [said(1, "我周六要去医院"), said(2, "复查膝盖的事就算了")];
    assert_eq!(said_at(two[0].at), said_at(two[1].at));
    assert_eq!(kept_quoting(&two, "去医院复查膝盖", &[0, 1]), 0);
    // Each said in its own words is kept.
    assert_eq!(kept_quoting(&two, "我周六要去医院", &[0]), 1);
}

/// A message they forwarded, read with what they typed beside it, as one
/// message (`sessions::PASSED`).
fn forward(id: i32, typed: &str, forwarded: &str) -> Spoken {
    let text = format!("{typed}\n{forwarded}");
    Spoken {
        passed: std::iter::once(text.len() - forwarded.len()..text.len()).collect(),
        text,
        ..line(id, true, i64::from(id))
    }
}

/// What they forwarded is shown as passed on, their words beside it as
/// theirs, both of the one message: nothing is kept from what they passed
/// on, and what they said themselves is kept as ever.
#[test]
fn what_they_forward_is_shown_as_passed_on_beside_their_own_words() {
    let lines = [
        forward(1, "我妈刚发来的", "下周三我坐高铁去上海看你小姨"),
        line(2, false, 2),
    ];
    let at: Vec<Option<String>> = lines.iter().map(|line| Some(said_at(line.at))).collect();
    let ids = messages_of(&lines);
    let (parts, of) = in_parts(&lines, &at, &ids);
    let shown: Vec<(Who, &str)> = parts.iter().map(|part| (part.who, part.text)).collect();
    assert_eq!(
        shown,
        [
            (Who::Them, "我妈刚发来的\n"),
            (Who::Passed, "下周三我坐高铁去上海看你小姨"),
            (Who::You, "第2句，说了点什么"),
        ]
    );
    assert_eq!(of, [0, 0, 1]);
    assert_eq!(parts[0].message, parts[1].message);
    assert_eq!(kept_quoting(&lines, "下周三我坐高铁去上海看你小姨", &[1]), 0);
    assert_eq!(kept_quoting(&lines, "下周三我坐高铁去上海看你小姨", &[0]), 0);
    assert_eq!(kept_quoting(&lines, "我妈刚发来的", &[0]), 1);
    assert_eq!(lines[0].own_words(), "我妈刚发来的");
    // A message with nothing passed on is shown as it always was.
    let plain = [line(3, true, 3)];
    let (at, ids) = ([None], messages_of(&plain));
    let (parts, _) = in_parts(&plain, &at, &ids);
    assert_eq!(parts.len(), 1);
    assert_eq!(parts[0].who, Who::Them);
    assert_eq!(parts[0].text, plain[0].text);
}

/// A message all of which they passed on is none of theirs to count in a
/// pass, and is given nowhere as theirs to place; one with their words in
/// it gives only those.
#[test]
fn a_message_all_passed_on_is_no_line_of_theirs() {
    let all = {
        let text = "下周三我坐高铁去上海看你小姨".to_string();
        Spoken {
            passed: std::iter::once(0..text.len()).collect(),
            text,
            ..line(1, true, 1)
        }
    };
    let one = std::slice::from_ref(&all);
    let (at, ids) = ([None], messages_of(one));
    assert_eq!(in_parts(one, &at, &ids).0[0].who, Who::Passed);
    // Thirteen of theirs are one more than a pass; twelve and this are not.
    let mut thirteen: Vec<Spoken> = (0..13)
        .map(|index| line(index + 1, true, index as i64))
        .collect();
    assert_eq!(this_pass(&thirteen), 0..12);
    thirteen[0] = all.clone();
    assert_eq!(this_pass(&thirteen), 0..13);
    let mixed = forward(2, "我妈刚发来的", "下周三我坐高铁去上海看你小姨");
    let stretch = [all, mixed, line(3, false, 3)];
    let given: Vec<(i32, String)> = messages(&stretch, &stretch, None)
        .into_iter()
        .map(|(line, text)| (line.id, text))
        .collect();
    assert_eq!(
        given,
        [(2, "我妈刚发来的".to_string()), (3, "第3句，说了点什么".to_string())]
    );
}

/// A long message is gone over part by part, what they passed on in it
/// still where it was in each part.
#[test]
fn what_they_passed_on_stays_where_it_was_in_each_part() {
    let forwarded = "转".repeat(raw::PART_CHARS + 10);
    let long = forward(1, "看看这个", &forwarded);
    let parts = by_part(vec![long.clone()], None);
    assert!(parts.len() > 1);
    let passed: String = (parts.iter())
        .flat_map(|part| raw::passed_parts(&part.text, &part.passed))
        .filter(|(passed, _)| *passed)
        .map(|(_, text)| text)
        .collect();
    assert_eq!(passed, forwarded);
    assert_eq!(
        parts.iter().map(Spoken::own_words).collect::<Vec<_>>().concat(),
        "看看这个"
    );
}

fn said(who: Who, text: &str) -> raw::Line<'_> {
    raw::Line {
        who,
        text,
        in_game: false,
        before: false,
        at: None,
        message: None,
    }
}

/// Going over reads an answer as production reads it, holding each fact to
/// their words; only the memory bench's switch reads it without the
/// evidence gate, and then words they passed on still keep nothing.
#[tokio::test]
async fn going_over_is_read_without_the_evidence_gate_only_for_the_bench() {
    let lines = [
        said(Who::Them, "我下个月搬去杭州"),
        said(Who::Passed, "你爸膝盖又疼了"),
    ];
    let fact = |fact: &str, evidence: &str| {
        serde_json::json!({"fact": fact, "evidence": evidence, "from": [0], "concepts": [],
            "whenFor": [], "topic": {"on": "", "name": ""},
            "happened": {"from": "", "to": "", "about": false}, "state": "", "open": null,
            "replaces": []})
    };
    let answer = serde_json::json!({
        "lasting": [
            fact("下个月搬去杭州", "我下个月搬去杭州"),
            fact("很爱吃辣", "我超爱吃辣的"),
            fact("爸爸膝盖又疼了", "你爸膝盖又疼了"),
        ],
        "tookBack": [], "letGo": [], "moment": [], "known": [], "notToKeep": [],
        "said": [], "own": [], "putOnto": [],
    })
    .to_string();
    let read = || parse(&answer, &lines, &[], &[], 0, None).unwrap();
    let facts = |got: raw::RawSettled| -> Vec<String> {
        (got.settled.lasting.into_iter())
            .map(|one| one.fact)
            .collect()
    };
    let held = read();
    assert_eq!(
        held,
        raw::parse_raw_settle(&answer, &lines, &[], &[], 0, None).unwrap()
    );
    assert_eq!(facts(held), ["下个月搬去杭州"]);
    let off = super::super::super::memory_bench::with_no_evidence_gate(async { read() }).await;
    assert_eq!(facts(off), ["下个月搬去杭州", "很爱吃辣"]);
}

/// Production cannot go over a talk without the evidence gate. The core's
/// reading without it is compiled only with `test-ablation`, which the
/// backend asks for in its dev-dependencies alone (a build of the site has
/// none of them), and the backend names it only in test code: the memory
/// bench (a `#[cfg(test)]` module), tests, and the seam in `settle_raw.rs`
/// behind `#[cfg(test)]`.
#[test]
fn production_cannot_take_the_evidence_gate_out() {
    let backend = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let manifest = std::fs::read_to_string(backend.join("Cargo.toml")).unwrap();
    let (built, dev) = manifest.split_once("\n[dev-dependencies]\n").unwrap();
    assert!(!built.contains("test-ablation"));
    let dev = dev.split("\n[").next().unwrap();
    assert!(
        dev.lines()
            .any(|line| line.starts_with("myriad-merope =") && line.contains("\"test-ablation\""))
    );
    // Nor does any other member of the workspace.
    let root = backend.parent().unwrap();
    for other in ["Cargo.toml", "backend/migrations", "crates"] {
        let path = root.join(other);
        let mut stack = vec![path];
        while let Some(path) = stack.pop() {
            if path.is_dir() {
                if path.ends_with("target") || path.ends_with("node_modules") {
                    continue;
                }
                stack.extend(std::fs::read_dir(&path).unwrap().map(|one| one.unwrap().path()));
            } else if path.file_name().is_some_and(|name| name == "Cargo.toml") {
                let text = std::fs::read_to_string(&path).unwrap();
                assert!(!text.contains("test-ablation"), "{}", path.display());
            }
        }
    }
    let merope = backend.join("src/services/agent/merope");
    let module = std::fs::read_to_string(merope.join("mod.rs")).unwrap();
    assert!(module.contains("#[cfg(test)]\nmod memory_bench;\n"));
    let seam = std::fs::read_to_string(merope.join("chat_remember/settle_raw.rs")).unwrap();
    let guarded = "    #[cfg(test)]\n    if super::super::memory_bench::without_evidence_gate() {\n        \
                   return raw::parse_raw_settle_without_evidence_gate(\n";
    let mut stack = vec![backend.join("src")];
    let mut named = Vec::new();
    while let Some(path) = stack.pop() {
        if path.is_dir() {
            stack.extend(std::fs::read_dir(&path).unwrap().map(|one| one.unwrap().path()));
            continue;
        }
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        let code: Vec<&str> = (text.lines())
            .filter(|line| !line.trim_start().starts_with("//"))
            .filter(|line| {
                ["without_evidence_gate", "no_evidence_gate", "NO_EVIDENCE_GATE"]
                    .iter()
                    .any(|word| line.contains(word))
            })
            .collect();
        if code.is_empty() {
            continue;
        }
        let relative = path.strip_prefix(backend).unwrap().to_string_lossy().to_string();
        let test_only = relative.contains("/memory_bench/")
            || relative.ends_with("/memory_bench.rs")
            || relative.ends_with("_tests.rs");
        if !test_only {
            assert!(
                relative.ends_with("chat_remember/settle_raw.rs"),
                "{relative} names taking the evidence gate out"
            );
            assert_eq!(code.len(), 2, "{code:?}");
            assert_eq!(seam.matches(guarded).count(), 1);
        }
        named.push(relative);
    }
    assert!(named.iter().any(|path| path.ends_with("chat_remember/settle_raw.rs")));
}
