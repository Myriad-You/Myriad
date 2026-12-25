//! 自己的眼睛和嘴每天一共画多少张。按内容留存只管住同一张脸；换一个像素就是另一张，
//! 总数由这里管。计在库里（`ai_quota_usage`，按 UTC 日），先占后画：几个页面同时要也
//! 不会多画，进程重启也不清零。

use chrono::{DateTime, Days, NaiveTime, Utc};
use sea_orm::{ConnectionTrait, DatabaseBackend, DatabaseConnection, DbErr, Statement};

/// About ten figures, some 2.5 US dollars.
pub(super) const MOST_A_DAY: i32 = 40;

const SCOPE: &str = "site:own-face";
const COUNTED: &str = "drawings";

/// One drawing counted, on the day it was asked for.
pub(super) struct Counted {
    user_id: i32,
    day: DateTime<Utc>,
}

/// Counts one more drawing today; none when there were `MOST_A_DAY` already.
pub(super) async fn count(db: &DatabaseConnection, user_id: i32) -> Result<Option<Counted>, DbErr> {
    let now = crate::clock::now();
    let day = now.date_naive().and_time(NaiveTime::MIN).and_utc();
    let counted = db
        .execute_raw(Statement::from_sql_and_values(
            DatabaseBackend::Postgres,
            r#"
INSERT INTO ai_quota_usage AS q
    (user_id, scope, quota_type, used, "limit", period_start, period_end, updated_at)
VALUES ($1, $2, $3, 1, $4, $5::timestamptz, $6::timestamptz, $7::timestamptz)
ON CONFLICT (user_id, scope, quota_type, period_start) DO UPDATE
SET used = q.used + 1, "limit" = EXCLUDED."limit", updated_at = EXCLUDED.updated_at
WHERE q.used < EXCLUDED."limit"
"#,
            [
                user_id.into(),
                SCOPE.into(),
                COUNTED.into(),
                MOST_A_DAY.into(),
                day.into(),
                (day + Days::new(1)).into(),
                now.into(),
            ],
        ))
        .await?;
    Ok((counted.rows_affected() == 1).then_some(Counted { user_id, day }))
}

impl Counted {
    /// Nothing was asked of the provider for it after all.
    pub(super) async fn give_back(self, db: &DatabaseConnection) {
        let given = db
            .execute_raw(Statement::from_sql_and_values(
                DatabaseBackend::Postgres,
                r#"
UPDATE ai_quota_usage
SET used = used - 1
WHERE user_id = $1 AND scope = $2 AND quota_type = $3
  AND period_start = $4::timestamptz AND used > 0
"#,
                [
                    self.user_id.into(),
                    SCOPE.into(),
                    COUNTED.into(),
                    self.day.into(),
                ],
            ))
            .await;
        if let Err(error) = given {
            tracing::warn!(%error, "an own face drawing that was never asked for stays counted today");
        }
    }
}
