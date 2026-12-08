//! What a Work turn on one of her own proposals came to, and so whether the
//! proposal is done: only a result in hand is. What she said she would do
//! (words, no step returned anything) and a request handed on whose result
//! comes later (submitted, queued) leave it not done, waiting. Judged on
//! what the code can see of the turn, the response as the API serializes it
//! (the same on every path: a turn as it ends, an autonomy run, a run waited
//! on after a restart), never on her words.

use super::*;

/// What a Work turn on one of her proposals came to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum WorkOutcome {
    /// Stopped for someone: a question, a confirmation.
    Asking,
    /// Did not go through: an error, blocked, unsupported, a task not
    /// completed, a step that said it failed, or no word that it succeeded.
    Failed,
    /// Went through with no step returning anything: only what she said.
    Draft,
    /// Its last step handed the work on (submitted, queued): what comes of
    /// it comes later.
    Requested,
    /// A step returned its result.
    Result,
    /// Ended without a response to read (a run waited on after a restart
    /// whose saved response is gone): no result seen.
    Unseen,
}

impl WorkOutcome {
    /// Where the proposal stands after it: done only with a result.
    pub(crate) const fn intention_status(self) -> IntentStatus {
        match self {
            Self::Asking | Self::Draft | Self::Requested | Self::Unseen => IntentStatus::Waiting,
            Self::Failed => IntentStatus::Failed,
            Self::Result => IntentStatus::Completed,
        }
    }
}

/// What the turn `response` (an `ApiResponse` as serialized) came to.
pub(crate) fn work_outcome(response: &Value) -> WorkOutcome {
    let kind = response
        .get("responseType")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let task_status = response.pointer("/task/status").and_then(Value::as_str);
    // `confirmation_required` is no longer made (`agent_response_type_name`);
    // a response kept from before is still a question.
    if task_status == Some("waiting_for_input") || kind == "confirmation_required" {
        return WorkOutcome::Asking;
    }
    let data = response.get("data");
    let flag = |key: &str| data.and_then(|data| data.get(key)).and_then(Value::as_bool);
    if response.get("success").and_then(Value::as_bool) != Some(true)
        || !matches!(kind, "answer" | "task_completed")
        || task_status.is_some_and(|status| status != "completed")
        || flag("blocked") == Some(true)
        || flag("unsupported") == Some(true)
        || flag("success") == Some(false)
    {
        return WorkOutcome::Failed;
    }
    // What the Work steps returned: a Work turn's `data` is its last step's
    // successful output, with the plan beside it (`work_loop`
    // `checkpoint_response`). Her own bookkeeping (discover_tools,
    // update_plan, read_result…) counts as steps of the task but is never
    // put there, so `task.completedSteps` cannot tell a draft.
    let returned = data
        .and_then(Value::as_object)
        .is_some_and(|data| data.keys().any(|key| key != "workPlan"));
    if !returned {
        return WorkOutcome::Draft;
    }
    if data.is_some_and(handed_on) {
        return WorkOutcome::Requested;
    }
    WorkOutcome::Result
}

/// What the Work on her proposal came to when no one was there as its turn
/// ended (a run waited on after a restart, one found ended at boot): its
/// saved response (`saved`, an `ApiResponse` as serialized) judged as every
/// other end is; without it, no result seen if the task completed
/// (`task_completed`), failed if it did not.
pub(crate) fn ended_work_outcome(saved: Option<&Value>, task_completed: bool) -> WorkOutcome {
    match saved {
        Some(response) => work_outcome(response),
        None if task_completed => WorkOutcome::Unseen,
        None => WorkOutcome::Failed,
    }
}

/// Whether a step's output says it only handed the work on: a background
/// task submitted (`task.submit`), a platform refresh submitted for each
/// platform it reached (`platform.refresh`), an action queued for the page
/// (`page.interact`, which does not mean it was done).
fn handed_on(output: &Value) -> bool {
    if output.get("status").and_then(Value::as_str) == Some("submitted")
        || output.get("queued").and_then(Value::as_bool) == Some(true)
    {
        return true;
    }
    let Some(results) = output.get("results").and_then(Value::as_array) else {
        return false;
    };
    fn status(item: &Value) -> Option<&str> {
        item.get("status").and_then(Value::as_str)
    }
    results.iter().any(|item| status(item) == Some("submitted"))
        && results
            .iter()
            .all(|item| matches!(status(item), Some("submitted" | "failed")))
}

/// Moves the proposal `intent_id` along by what the turn `response` came to,
/// with `summary` (what she said of it).
pub(crate) async fn finish_intention_work(
    db: &DatabaseConnection,
    intent_id: Option<&str>,
    user_id: i32,
    response: &Value,
    summary: Option<String>,
) {
    settle_intention_work(db, intent_id, user_id, work_outcome(response), summary).await;
}

/// Moves the proposal `intent_id` along by `outcome`, with `summary`. One
/// still waiting stays as it is, what she said of it too: a run waited on
/// after a restart is waiting already, and the state allows no move from
/// waiting to waiting.
pub(crate) async fn settle_intention_work(
    db: &DatabaseConnection,
    intent_id: Option<&str>,
    user_id: i32,
    outcome: WorkOutcome,
    summary: Option<String>,
) {
    let Some(intent_id) = intent_id else {
        return;
    };
    let status = outcome.intention_status();
    tracing::info!(
        intent_id,
        ?outcome,
        "[Agent API] what the work on her proposal came to"
    );
    if status == IntentStatus::Waiting {
        match IntentStore::new(db.clone()).find(intent_id, user_id).await {
            Ok(intent) if intent.status == IntentStatus::Waiting => return,
            Ok(_) => {}
            Err(error) => {
                tracing::warn!(%error, intent_id, "[Agent API] intention not read before it was moved");
            }
        }
    }
    advance_intention_work(db, Some(intent_id), user_id, status, summary).await;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn turn(kind: &str, task: Option<Value>, data: Option<Value>) -> Value {
        let mut response = json!({"success": true, "responseType": kind, "message": ""});
        if let Some(task) = task {
            response["task"] = task;
        }
        if let Some(data) = data {
            response["data"] = data;
        }
        response
    }

    fn task(status: &str, steps_done: u64) -> Option<Value> {
        Some(json!({"taskId": "t", "status": status, "completedSteps": steps_done}))
    }

    #[test]
    fn only_a_result_in_hand_completes_her_proposal() {
        let done = turn("answer", task("completed", 2), Some(json!({"saved": 3})));
        assert_eq!(work_outcome(&done), WorkOutcome::Result);
        assert_eq!(
            WorkOutcome::Result.intention_status(),
            IntentStatus::Completed
        );
    }

    #[test]
    fn words_alone_are_a_draft_and_leave_it_waiting() {
        for draft in [
            turn("answer", None, None),
            turn(
                "answer",
                task("completed", 0),
                Some(json!({"workPlan": null})),
            ),
        ] {
            assert_eq!(work_outcome(&draft), WorkOutcome::Draft);
        }
        assert_eq!(WorkOutcome::Draft.intention_status(), IntentStatus::Waiting);
    }

    #[test]
    fn a_request_handed_on_is_not_done() {
        for output in [
            json!({"status": "submitted", "taskId": "b1"}),
            json!({"success": true, "queued": true}),
            json!({"results": [{"status": "submitted"}, {"status": "failed"}]}),
        ] {
            let sent = turn("answer", task("completed", 1), Some(output));
            assert_eq!(work_outcome(&sent), WorkOutcome::Requested);
        }
        assert_eq!(
            WorkOutcome::Requested.intention_status(),
            IntentStatus::Waiting
        );
        // A platform that answered with its result is a result.
        let mixed = json!({"results": [{"status": "submitted"}, {"status": "done"}]});
        let got = turn("answer", task("completed", 1), Some(mixed));
        assert_eq!(work_outcome(&got), WorkOutcome::Result);
    }

    #[test]
    fn asking_waits_and_what_did_not_go_through_failed() {
        assert_eq!(
            work_outcome(&turn("confirmation_required", None, None)),
            WorkOutcome::Asking
        );
        assert_eq!(
            work_outcome(&turn("task_completed", task("waiting_for_input", 1), None)),
            WorkOutcome::Asking
        );
        assert_eq!(
            work_outcome(&turn("clarification", None, None)),
            WorkOutcome::Failed
        );
        let blocked = turn(
            "answer",
            task("completed", 1),
            Some(json!({"blocked": true})),
        );
        assert_eq!(work_outcome(&blocked), WorkOutcome::Failed);
        let unsupported = turn(
            "answer",
            task("completed", 1),
            Some(json!({"unsupported": true})),
        );
        assert_eq!(work_outcome(&unsupported), WorkOutcome::Failed);
        assert_eq!(
            work_outcome(&turn("answer", task("failed", 1), None)),
            WorkOutcome::Failed
        );
        let mut refused = turn("answer", task("completed", 1), None);
        refused["success"] = json!(false);
        assert_eq!(work_outcome(&refused), WorkOutcome::Failed);
    }

    /// A run waited on after a restart once took no word of success as
    /// success; now it did not go through.
    #[test]
    fn no_word_of_success_did_not_go_through() {
        let mut silent = turn("answer", task("completed", 1), None);
        silent.as_object_mut().unwrap().remove("success");
        assert_eq!(work_outcome(&silent), WorkOutcome::Failed);
        let cancelled = json!({
            "success": false, "responseType": "error", "message": "",
            "task": {"taskId": "t", "status": "cancelled", "progress": 0}
        });
        assert_eq!(work_outcome(&cancelled), WorkOutcome::Failed);
    }

    /// Her bookkeeping counts as steps of the task, and puts nothing in
    /// `data`: a turn of only that, then words, is a draft.
    #[test]
    fn bookkeeping_alone_is_a_draft() {
        let plan = Some(json!({"workPlan": "1. look"}));
        assert_eq!(
            work_outcome(&turn("answer", task("completed", 3), plan)),
            WorkOutcome::Draft
        );
    }

    #[test]
    fn a_step_that_says_it_failed_did_not_go_through() {
        let all_failed = json!({"success": false, "results": [{"status": "failed"}]});
        assert_eq!(
            work_outcome(&turn("answer", task("completed", 1), Some(all_failed))),
            WorkOutcome::Failed
        );
    }

    /// A Work that ended with no one there (found at boot, or waited on
    /// after a restart) is judged by its saved response, never as done
    /// only because its task completed.
    #[test]
    fn work_ended_unwatched_is_judged_by_what_it_saved() {
        let draft = turn(
            "answer",
            task("completed", 2),
            Some(json!({"workPlan": "1. look"})),
        );
        assert_eq!(ended_work_outcome(Some(&draft), true), WorkOutcome::Draft);
        let handed_on = turn(
            "answer",
            task("completed", 1),
            Some(json!({"taskId": "steam_1", "status": "submitted"})),
        );
        assert_eq!(
            ended_work_outcome(Some(&handed_on), true),
            WorkOutcome::Requested
        );
        let result = turn("answer", task("completed", 1), Some(json!({"items": [1]})));
        assert_eq!(ended_work_outcome(Some(&result), true), WorkOutcome::Result);
        assert_eq!(ended_work_outcome(None, true), WorkOutcome::Unseen);
        assert_eq!(ended_work_outcome(None, false), WorkOutcome::Failed);
        assert_eq!(
            ended_work_outcome(None, true).intention_status(),
            IntentStatus::Waiting
        );
    }

    #[test]
    fn a_result_never_read_is_not_done() {
        assert_eq!(
            WorkOutcome::Unseen.intention_status(),
            IntentStatus::Waiting
        );
    }
}
