//! Stretch-batched 「现在」 updates for multi-fact stretches, orchestrated
//! through the shared core (`myriad_nodes::stands::step_batch_*`).

use std::collections::{HashMap, HashSet};

use myriad_nodes::stands::{
    self, BatchStepInput, BatchStepReadInput, KnownIn, NodeIn, PersonIn, StillSo,
};
use sea_orm::DatabaseConnection;

use super::{
    Error,
    facts::Fact,
    read,
    standing::{UNREADABLE, ask, counted, day_of, log_left, write_rows},
};
use crate::services::agent::memory::unified::{Audience, MemoryKind};
use crate::services::agent::merope::keeping;
use crate::services::agent::merope::keeping::{
    FoldedNodes, LearnedOn, MemoriesBroughtToMind, PlacementOf, StandingSeen, SyncNow, want,
};
use crate::services::her_log::pen::Thought;

/// Output a batched stretch step may take, thinking included.
const BATCH_STEP_OUTPUT: u32 = 3072;

pub(super) async fn placement_on(
    db: &DatabaseConnection,
    memory: &str,
) -> Result<Vec<String>, Error> {
    Ok(want(db, PlacementOf { memory })
        .await?
        .and_then(|placement| placement.node_id)
        .into_iter()
        .collect())
}

pub(super) async fn recall_candidates(
    db: &DatabaseConnection,
    user_id: i32,
    present: &Audience,
    facts: &[Fact],
    fact: &Fact,
) -> Result<Vec<(String, KnownIn)>, Error> {
    let recalled = want(
        db,
        MemoriesBroughtToMind {
            user_id,
            present,
            said: &fact.text,
            kinds: &MemoryKind::ABOUT_PERSON,
            at_most: stands::KNOWN * 2,
        },
    )
    .await?;
    let mut out = Vec::new();
    for record in recalled
        .into_iter()
        .filter(|record| !facts.iter().any(|kept| kept.memory == record.id))
    {
        let on = placement_on(db, &record.id).await?;
        out.push((
            record.id,
            KnownIn {
                text: crate::services::agent::merope::ingest::compact_summary(&record.content),
                on,
            },
        ));
    }
    Ok(out)
}

/// The people of theirs the audience keeps a node for (`heads`), each with
/// the name the node goes by and its other names, by node id: a fact naming
/// one of them another way (老妈 for 妈妈) still changes what stands of
/// them. A node gone (absorbed, forgotten, taken back) names no one.
fn people_of(heads: &HashMap<String, read::Head>) -> Vec<PersonIn> {
    let mut people: Vec<(&str, PersonIn)> = heads
        .values()
        .filter(|head| head.kind.as_deref() == Some("person"))
        .filter(|head| !matches!(head.status.as_str(), "absorbed" | "forgotten" | "retracted"))
        .filter_map(|head| {
            let person = PersonIn {
                name: head.name.clone()?,
                aliases: head.aliases.clone(),
            };
            Some((head.node_id.as_str(), person))
        })
        .collect();
    people.sort_by(|one, other| one.0.cmp(other.0));
    people.into_iter().map(|(_, person)| person).collect()
}

/// The people the core is told of for facts kept in `present`: in a
/// private talk every live person node of its audience ([`people_of`]); in
/// a group none, so a name is one person there only as written, but for
/// case and width. A group's person nodes and their other names are the
/// group's, learned from what any member says, and nothing ties one to the
/// member whose fact it is: one member's 老妈 never reaches another's
/// mother by a name someone gave her there.
pub(super) fn people_for(present: &Audience, heads: &HashMap<String, read::Head>) -> Vec<PersonIn> {
    if present.is_group() {
        return Vec::new();
    }
    people_of(heads)
}

/// Ordered node ids for `stands::step_*`: primary touched nodes (`own ∪ known.on`)
/// first, followed by all remaining live non-`her` nodes in `heads` sorted by id
/// so #194 lets 「现在」 inspect and update standing items on other topics too.
pub(super) fn step_node_ids<'a>(
    audience: &str,
    primary: impl Iterator<Item = &'a String>,
    heads: &HashMap<String, read::Head>,
) -> Vec<String> {
    let her = myriad_nodes::node_id(audience, "her").ok();
    let is_her = |id: &str, head: Option<&read::Head>| {
        her.as_deref() == Some(id) || head.and_then(|h| h.node_key.as_deref()) == Some("her")
    };
    let mut ordered = Vec::new();
    let mut seen = HashSet::new();
    for id in primary {
        if !is_her(id, heads.get(id)) && seen.insert(id.clone()) {
            ordered.push(id.clone());
        }
    }
    if ordered.is_empty() {
        return ordered;
    }
    let mut rest: Vec<&str> = heads
        .values()
        .filter(|head| {
            !is_her(&head.node_id, Some(head))
                && super::known::is_live(&head.status)
                && !seen.contains(&head.node_id)
        })
        .map(|head| head.node_id.as_str())
        .collect();
    rest.sort_unstable();
    for id in rest {
        if seen.insert(id.to_string()) {
            ordered.push(id.to_string());
        }
    }
    ordered
}

pub(super) async fn collect_nodes<'a>(
    db: &DatabaseConnection,
    owner: i32,
    audience: &str,
    ids: impl Iterator<Item = &'a String>,
    heads: &HashMap<String, read::Head>,
) -> Result<Vec<NodeIn>, Error> {
    let ordered = step_node_ids(audience, ids, heads);
    let folded = FoldedNodes {
        user_id: owner,
        audience,
        nodes: &ordered,
    };
    let mut folded_map = want(db, folded).await?;
    let mut nodes: Vec<NodeIn> = Vec::with_capacity(ordered.len());
    for id in ordered {
        if let Some(folded) = folded_map.remove(&id) {
            let head = heads.get(&id);
            nodes.push(NodeIn {
                id,
                name: head.and_then(|head| head.name.clone()),
                kind: head.and_then(|head| head.kind.clone()),
                folded,
            });
        }
    }
    Ok(nodes)
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn step_batch(
    db: &DatabaseConnection,
    user_id: i32,
    owner: i32,
    present: &Audience,
    audience: &str,
    facts: &[Fact],
    replaced: &[String],
    heads: &HashMap<String, read::Head>,
    pen: &Thought,
) -> Result<usize, Error> {
    let batch = batch_of(
        db, user_id, owner, present, audience, facts, replaced, heads,
    )
    .await?;
    let prepared = stands::step_batch_prepare(batch.clone())?;
    let Some(output) = Box::pin(ask(
        user_id,
        "memory_standing_step",
        "standing_step_batch",
        BATCH_STEP_OUTPUT,
        &prepared,
    ))
    .await
    else {
        if !prepared.skip {
            keeping::tell(keeping::Told::NoAnswer { building: false });
            tracing::info!("[memory-nodes] how things stand not asked: no answer");
        }
        return Ok(0);
    };
    let read = stands::step_batch_read(BatchStepReadInput {
        output,
        sync: want(db, SyncNow { owner }).await,
        facts: batch.facts,
        known: batch.known,
        nodes: batch.nodes,
        people: batch.people,
    })?;
    if read.unreadable {
        let total = counted(&UNREADABLE);
        keeping::tell(keeping::Told::Unreadable { building: false });
        tracing::info!(
            total,
            "[memory-nodes] how things stand not written: the answer read as nothing"
        );
        return Ok(0);
    }
    log_left(None, &read.left);
    let mut by_memory: Vec<(String, Vec<StillSo>)> = Vec::new();
    for one in read.still_so {
        let item = StillSo {
            node: one.node,
            item: one.item,
        };
        match by_memory.iter_mut().find(|(mem, _)| *mem == one.memory) {
            Some((_, list)) => {
                if !list.contains(&item) {
                    list.push(item);
                }
            }
            None => by_memory.push((one.memory, vec![item])),
        }
    }
    let written = write_rows(db, owner, audience, read.rows, false, pen).await;
    for (memory, still) in by_memory {
        want(
            db,
            StandingSeen {
                user_id: owner,
                audience,
                fact: &memory,
                still: &still,
            },
        )
        .await;
    }
    Ok(written)
}

#[allow(clippy::too_many_arguments)]
async fn batch_of(
    db: &DatabaseConnection,
    user_id: i32,
    owner: i32,
    present: &Audience,
    audience: &str,
    facts: &[Fact],
    replaced: &[String],
    heads: &HashMap<String, read::Head>,
) -> Result<BatchStepInput, Error> {
    let mut own_all: Vec<Vec<String>> = Vec::with_capacity(facts.len());
    let mut per_fact: Vec<Vec<(String, KnownIn)>> = Vec::with_capacity(facts.len());
    for fact in facts {
        own_all.push(placement_on(db, &fact.memory).await?);
        per_fact.push(recall_candidates(db, user_id, present, facts, fact).await?);
    }
    // Prioritize Nowhere facts first in round-robin so placed facts cannot
    // starve their recall candidates out of the shared KNOWN cap.
    let order: Vec<usize> = (0..facts.len())
        .filter(|i| own_all[*i].is_empty())
        .chain((0..facts.len()).filter(|i| !own_all[*i].is_empty()))
        .collect();
    let mut seen_known: HashSet<String> = HashSet::new();
    let mut known: Vec<KnownIn> = Vec::new();
    let mut round = 0usize;
    while known.len() < stands::KNOWN {
        let mut progressed = false;
        for &idx in &order {
            if known.len() >= stands::KNOWN {
                break;
            }
            if let Some((id, item)) = per_fact[idx].get(round) {
                progressed = true;
                if seen_known.insert(id.clone()) {
                    known.push(item.clone());
                }
            }
        }
        if !progressed {
            break;
        }
        round += 1;
    }
    let ids = own_all
        .iter()
        .flatten()
        .chain(known.iter().flat_map(|k| k.on.iter()));
    let nodes = collect_nodes(db, owner, audience, ids, heads).await?;
    let mems: Vec<String> = facts.iter().map(|fact| fact.memory.clone()).collect();
    let learned = want(db, LearnedOn { memories: mems }).await?;
    let fact_inputs = facts
        .iter()
        .zip(own_all)
        .map(|(fact, on)| stands::FactIn {
            memory: fact.memory.clone(),
            text: fact.text.clone(),
            happened: fact
                .standing
                .happened
                .as_ref()
                .map(|happened| happened.from.clone()),
            learned: learned.get(&fact.memory).and_then(|at| day_of(*at)),
            replaced: replaced.contains(&fact.memory),
            on,
        })
        .collect();
    Ok(BatchStepInput {
        facts: fact_inputs,
        known,
        nodes,
        people: people_for(present, heads),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn head(id: &str, kind: &str, name: &str, aliases: &[&str], status: &str) -> read::Head {
        read::Head {
            node_id: id.into(),
            node_key: None,
            kind: Some(kind.into()),
            name: Some(name.into()),
            aliases: aliases.iter().map(|alias| alias.to_string()).collect(),
            status: status.into(),
        }
    }

    /// The people the core is told of are the audience's live person
    /// nodes, each with its names; with them a fact calling 妈妈 老妈
    /// ends what stands of her instead of leaving it as another person's.
    #[test]
    fn a_fact_calling_a_person_by_another_of_her_names_ends_what_stands_of_her() {
        let heads: HashMap<String, read::Head> = [
            head("n-mom", "person", "妈妈", &["Mom", "老妈"], "active"),
            head("n-run", "topic", "跑步", &["慢跑"], "active"),
            head("n-old", "person", "婆婆", &["老妈"], "absorbed"),
        ]
        .into_iter()
        .map(|head| (head.node_id.clone(), head))
        .collect();
        let people = people_of(&heads);
        assert_eq!(
            people,
            [PersonIn {
                name: "妈妈".into(),
                aliases: vec!["Mom".into(), "老妈".into()],
            }]
        );
        // 妈妈's item: `p` and the hex of her name.
        let item = "pe5a688e5a688-abcdef0123";
        let folded = serde_json::json!({"entries": [], "standing": {
            "pe5a688e5a688-abcdef0123": {
                "base": ["u-pe5a688e5a688-abcdef0123"],
                "value": {"text": "妈妈在社区合唱团唱歌"}
            }
        }});
        let read = |people: Vec<PersonIn>| {
            stands::step_read(stands::StepReadInput {
                output: r#"{"whose": "老妈", "set": [], "end": [1], "add": []}"#.into(),
                sync: myriad_nodes::tags::Sync::Local("site".into()),
                fact: stands::FactIn {
                    memory: "m2".into(),
                    text: "老妈不去合唱团了".into(),
                    happened: None,
                    learned: Some("2026-11-20".into()),
                    replaced: false,
                    on: vec!["n-mom".into()],
                },
                known: Vec::new(),
                nodes: vec![NodeIn {
                    id: "n-mom".into(),
                    name: Some("妈妈".into()),
                    kind: Some("person".into()),
                    folded: folded.clone(),
                }],
                people,
            })
            .unwrap()
        };
        let got = read(people);
        assert!(got.left.is_empty(), "{:?}", got.left);
        assert_eq!(got.rows.len(), 1);
        assert_eq!(got.rows[0].body["item"], serde_json::json!(item));
        assert_eq!(got.rows[0].body["ended"], serde_json::json!(true));
        // Told of no one, 老妈 is another person's.
        assert_eq!(read(Vec::new()).left.len(), 1);
    }

    /// In a group a person node's other names are not taken: member A's
    /// fact about 老妈 leaves what stands on member B's mother's node, which
    /// someone there called 老妈, as it is. In a private talk the same node
    /// and fact are one person.
    #[test]
    fn in_a_group_one_members_name_for_someone_does_not_reach_anothers_by_an_alias() {
        let lin = head("n-lin", "person", "林阿姨", &["老妈"], "active");
        let heads: HashMap<String, read::Head> = [lin]
            .into_iter()
            .map(|head| (head.node_id.clone(), head))
            .collect();
        // 林阿姨's item: `p` and the hex of her name.
        let item = "pe69e97e998bfe5a7a8-0123456789";
        let read = |people: Vec<PersonIn>| {
            stands::step_read(stands::StepReadInput {
                output: r#"{"whose": "老妈", "set": [], "end": [1], "add": []}"#.into(),
                sync: myriad_nodes::tags::Sync::Local("site".into()),
                fact: stands::FactIn {
                    memory: "m-a".into(),
                    text: "老妈不去合唱团了".into(),
                    happened: None,
                    learned: Some("2026-11-20".into()),
                    replaced: false,
                    on: vec!["n-lin".into()],
                },
                known: Vec::new(),
                nodes: vec![NodeIn {
                    id: "n-lin".into(),
                    name: Some("林阿姨".into()),
                    kind: Some("person".into()),
                    folded: serde_json::json!({"entries": [], "standing": {
                        "pe69e97e998bfe5a7a8-0123456789": {
                            "base": ["u-pe69e97e998bfe5a7a8-0123456789"],
                            "value": {"text": "林阿姨在社区合唱团唱歌"}
                        }
                    }}),
                }],
                people,
            })
            .unwrap()
        };
        let group = Audience::group("qq:5", 7);
        let got = read(people_for(&group, &heads));
        assert!(got.rows.is_empty(), "{:?}", got.rows);
        assert_eq!(got.left.len(), 1);
        assert_eq!(got.left[0].item, item);
        let private = Audience::private(7);
        let got = read(people_for(&private, &heads));
        assert!(got.left.is_empty(), "{:?}", got.left);
        assert_eq!(got.rows[0].body["item"], serde_json::json!(item));
        assert_eq!(got.rows[0].body["ended"], serde_json::json!(true));
    }

    #[test]
    fn step_node_ids_puts_primary_first_appends_other_live_nodes_and_excludes_her_and_gone() {
        let audience = "personal:7";
        let her_id = myriad_nodes::node_id(audience, "her").unwrap();
        let mut heads: HashMap<String, read::Head> = [
            head("n-z", "person", "阿Ken", &[], "active"),
            head("n-b", "topic", "喝酒聚会", &[], "ongoing"),
            head("n-a", "topic", "跑步", &[], "active"),
            head("n-abs", "topic", "旧家", &[], "absorbed"),
            head("n-fgt", "topic", "忘了", &[], "forgotten"),
            head("n-ret", "topic", "撤回", &[], "retracted"),
            head("n-drm", "topic", "歇着", &[], "dormant"),
            head("n-sa", "topic", "暂存", &[], "set_aside"),
            read::Head {
                node_id: her_id.clone(),
                node_key: Some("her".into()),
                kind: Some("person".into()),
                name: Some("她".into()),
                aliases: Vec::new(),
                status: "active".into(),
            },
            read::Head {
                node_id: "n-her-by-key".into(),
                node_key: Some("her".into()),
                kind: Some("person".into()),
                name: Some("她".into()),
                aliases: Vec::new(),
                status: "active".into(),
            },
        ]
        .into_iter()
        .map(|h| (h.node_id.clone(), h))
        .collect();

        // Empty (or her-only) primary returns empty without loading elsewhere nodes.
        assert!(step_node_ids(audience, std::iter::empty(), &heads).is_empty());
        assert!(step_node_ids(audience, std::slice::from_ref(&her_id).iter(), &heads).is_empty());

        let primary = ["n-z".to_string(), "n-z".to_string(), her_id];
        let ordered = step_node_ids(audience, primary.iter(), &heads);
        assert_eq!(ordered, vec!["n-z", "n-a", "n-b"]);

        // Also check exclusion when node_key is absent and only node_id matches `her`.
        heads
            .get_mut(&myriad_nodes::node_id(audience, "her").unwrap())
            .unwrap()
            .node_key = None;
        let ordered_no_key = step_node_ids(audience, primary.iter(), &heads);
        assert_eq!(ordered_no_key, vec!["n-z", "n-a", "n-b"]);
    }

    #[test]
    fn elsewhere_topic_standing_item_is_marked_elsewhere_and_can_be_ended_in_step_and_batch() {
        let drink_item = stands::item_id("them", "n-drink", "u-drink-1", 0);
        let primary_folded = serde_json::json!({"entries": [], "standing": {}});
        let drink_folded = serde_json::json!({
            "entries": [],
            "standing": {
                drink_item.clone(): {
                    "at": 1760000007000000_i64,
                    "base": ["u-drink-1"],
                    "value": {"text": "每周五和阿Ken去鹿角"}
                }
            }
        });
        let nodes = vec![
            NodeIn {
                id: "n-aken".into(),
                name: Some("阿Ken".into()),
                kind: Some("person".into()),
                folded: primary_folded,
            },
            NodeIn {
                id: "n-drink".into(),
                name: Some("喝酒聚会".into()),
                kind: Some("topic".into()),
                folded: drink_folded,
            },
        ];
        let fact = stands::FactIn {
            memory: "m-beijing".into(),
            text: "阿Ken调去北京了".into(),
            happened: None,
            learned: Some("2026-11-20".into()),
            replaced: false,
            on: vec!["n-aken".into()],
        };

        let prep = stands::step_prepare(stands::StepInput {
            fact: fact.clone(),
            known: Vec::new(),
            nodes: nodes.clone(),
            people: Vec::new(),
        })
        .unwrap();
        assert!(!prep.skip);
        let parsed: serde_json::Value = serde_json::from_str(&prep.input).unwrap();
        assert_eq!(parsed["topics"], serde_json::json!(["阿Ken"]));
        assert_eq!(parsed["list"][0]["topic"], serde_json::json!("喝酒聚会"));
        assert_eq!(parsed["list"][0]["elsewhere"], serde_json::json!(true));

        let step_out = stands::step_read(stands::StepReadInput {
            output: r#"{"whose": "them", "set": [], "end": [1], "add": [{"topic": "阿Ken", "text": "阿Ken调去北京"}]}"#.into(),
            sync: myriad_nodes::tags::Sync::Local("site".into()),
            fact: fact.clone(),
            known: Vec::new(),
            nodes: nodes.clone(),
            people: Vec::new(),
        })
        .unwrap();
        assert!(step_out.rows.iter().any(|row| row.node == "n-drink"
            && row.body["item"] == serde_json::json!(drink_item)
            && row.body["ended"] == serde_json::json!(true)));

        let batch_prep = stands::step_batch_prepare(BatchStepInput {
            facts: vec![fact.clone()],
            known: Vec::new(),
            nodes: nodes.clone(),
            people: Vec::new(),
        })
        .unwrap();
        assert!(!batch_prep.skip);
        let batch_parsed: serde_json::Value = serde_json::from_str(&batch_prep.input).unwrap();
        assert_eq!(batch_parsed["topics"], serde_json::json!(["阿Ken"]));
        assert_eq!(
            batch_parsed["list"][0]["elsewhere"],
            serde_json::json!(true)
        );

        let batch_out = stands::step_batch_read(BatchStepReadInput {
            output: r#"{"whose": [{"fact": 1, "whose": "them"}], "set": [], "end": [{"fact": 1, "whose": "them", "item": 1}], "add": []}"#.into(),
            sync: myriad_nodes::tags::Sync::Local("site".into()),
            facts: vec![fact],
            known: Vec::new(),
            nodes,
            people: Vec::new(),
        })
        .unwrap();
        assert!(batch_out.rows.iter().any(|row| row.node == "n-drink"
            && row.body["item"] == serde_json::json!(drink_item)
            && row.body["ended"] == serde_json::json!(true)));
    }
}
