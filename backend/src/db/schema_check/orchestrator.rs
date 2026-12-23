//! Schema ensure orchestration, drift reporting, advisory lock.
use std::time::Duration;

use sea_orm::{ConnectionTrait, DatabaseConnection, DbErr};
use tokio::time::{Instant, sleep};

use super::ensure_heals::*;
use super::expected_indexes::get_expected_indexes;
use super::expected_schema::get_expected_schema;
use super::introspect::*;
use super::seeds::{ensure_default_config, ensure_default_platforms};

/// Schema 版本号
///
/// 修改此版本号用于记录新的结构基线；schema 安全比对本身会在每次启动执行。
/// 格式建议：YYYY.MM.DD 或语义版本 X.Y.Z
///
/// Marker for ops/logs + `_schema_versions`. Bump only with real schema/heal work.
///
/// 数字系列 `migrations/001`–`006` 是新库权威建表。没有文件的
/// `seaql_migrations` 行在 `Migrator::up` 之前删掉。普通缺列走
/// `get_expected_schema` 通用 ADD。Support floor: product ≥ 0.6.1（更老的实例
/// 先升到 0.6.1）：之前版本的建表、去重、数据修正 heal 都已删掉。
/// Current (0.6.2): AI 旧设置迁到「源 + 模型」：文本三档、图片、语音
/// （`upgrade_legacy_ai_settings`）；退役的配置行删掉（`drop_retired_rows`）；从没存过
/// 的设置从环境变量取一次初值（`seed_from_env`）；旧形状的行改写（`old_rows`）；旧媒体
/// 地址退场（`retire_legacy_media`）。最低支持版本提到 0.6.2 时，`2026.10.03.1` 就是新的
/// `SUPPORT_FLOOR_SCHEMA_MARK`。
/// 2026.10.09.1：同步她的设备表（`agent_sync_devices`，随 004 与
/// `ensure_persona_sync_tables` 一起建）。
/// 2026.10.10.1：她的时区 `agent_persona.zone`（空是站点自己的时区），旧库走通用 ADD。
/// 2026.10.10.2：记忆的取代边 `agent_memories.superseded_by`（写在旧行上）与来源端
/// `origin`（默认 `site`），旧库走通用 ADD。
/// 2026.10.10.3：她的心情变化记录 `agent_affect_events` 与锚点 `agent_affect_anchor`（随
/// 004 与 `ensure_persona_sync_tables` 一起建）。
/// 2026.10.10.4：人设逐字段的修订 `agent_persona.field_revs`（旧库走通用 ADD）与字段历史
/// `agent_persona_field_history`（随 004 与 `ensure_persona_sync_tables` 一起建）。
/// 2026.10.12.1：她主动说的话记下在子机上的 `say` 和「没说完」：
/// `agent_proactive_messages.say_id`、`metadata`（旧库走通用 ADD）。
/// 2026.10.12.2：记忆的「会用到的场合」`agent_memory_cues`（随 004 与
/// `ensure_memory_cues_table` 一起建）。
/// 2026.10.13.1：她的私聊变了由数据库在 `myriad_conversations` 上报（三张表上的触发器，
/// 随 004 与 `ensure_conversation_changes` 一起建）。
/// 2026.10.13.2：她从群里收来的表情包记着收自哪个群 `merope_stickers.kept_from`
/// （旧库走通用 ADD）。
/// 2026.10.13.3：她的主机租约 `agent_host_lease`（随 004 与 `ensure_persona_sync_tables`
/// 一起建，带只增的 epoch 与变化通知）；设备的旧母端标记 `agent_sync_devices.role` 和
/// 「最多一个母端」索引退场（同一份文件删掉）。
/// 2026.10.13.4：她不在站点时聊天应用的来信存进 `agent_channel_held`（D3，随 004 与
/// `ensure_persona_sync_tables` 一起建），回来后按到达顺序读。
/// 2026.10.13.5：把她搬进空站点的导入会话 `agent_host_import` 和它收到的内容
/// `agent_host_import_staging`（H3c，随 004 与 `ensure_persona_sync_tables` 一起建）。
/// 2026.10.13.6：第一次见面时把设备上的她合并进站点的她（H3d）：`agent_host_import`
/// 加 `kind`、`subject`、`preview`、`retired`（同一份文件里的 ADD COLUMN IF NOT EXISTS）。
/// 2026.10.14.1：她能住在设备上、搬回站点、用每日备份收回（H3e）：`agent_host_lease`
/// 的 `state` 加 `moved_out`（列放宽到 12）和上一次搬家 `done`，每日备份的记录
/// `agent_host_backups`，她住在别处时站点上办事的结果 `agent_kept_for_her`（都在同一份
/// `persona_sync.sql` 里，随 004 与 `ensure_persona_sync_tables` 一起建）。
/// 2026.10.15.1：笔记公开 slug `phantasi_items.slug`（旧库走通用 ADD）。
/// 同一笔记源内的部分唯一索引和已发布笔记的地址改写在 `ensure_note_slugs`
/// （索引带 WHERE，不进 `get_expected_indexes`，只读漂移检查看不见它）。
/// 2026.10.15.2：阅读进度 `phantasi_user_states.read_progress` 退场（003 不再建，旧库由
/// `drop_retired_columns` 删掉）。
/// 2026.10.18.1：媒体来源加 `kept`（Agent 从群里收下的表情包，原来记成 `channel`）。
/// 003 的 CHECK 直接带上；旧库由 `ensure_media_sources` 重建 CHECK 并回填存量。
/// 2026.10.23.1：服务端上她的日志（多端同步 S6）：`agent_log_*` 与执笔权的签发历史
/// `agent_lease_grants`、各端的位置 `agent_lease_ends`（`persona_log.sql`，随 004 与
/// `ensure_persona_log_tables` 一起建）。默认不用。
/// 2026.10.26.1：她在主机上的节点 `agent_nodes` 与节点日志 `agent_node_events`
/// （`agent_nodes.sql`，随 004 与 `ensure_agent_nodes_tables` 一起建）。
/// 2026.10.30.1：搬家来的笔记的旧地址 `phantasi_items.old_paths`（旧库走通用 ADD）。
/// 2026.11.01.1：她的日志按账号分开（`agent_log_*` 的键带 `user_id`），账改成每个受众一份
/// `agent_log_ledgers`，加伙伴 id `agent_log_partners`、别人的节点 `agent_log_elsewhere`、
/// 整份下载的 `peer_abi`。旧形状的日志从没开过，`persona_log.sql` 只在表空时重建；
/// 有行的旧表原样留着，她的日志拒绝打开（`her_log::admit`）。
/// 2026.11.03.1：她说过的话 `agent_speech_said`（「说过的话」账，她的日志没开时记在站点上；
/// `speech_said.sql`，随 004 与 `ensure_speech_said_table` 一起建）。
/// 2026.11.04.1：她把记下的事挂在哪个话题下：话题节点 `agent_topic_nodes` 与记忆的指向
/// `agent_memory_topics`（`topic_nodes.sql`，随 004 与 `ensure_topic_nodes_tables` 一起建）。
/// 2026.11.04.2：`agent_memory_topics.topic_id` 可以为空，表示她看过、没挂在任何话题下
/// （同一份 `topic_nodes.sql` 里补的 `ALTER`）。
/// 2026.11.04.3：话题上次整理的时间 `agent_topic_nodes.tidied_at`、记忆挂上去的时间
/// `agent_memory_topics.linked_at`（只有整理之后变过的话题才再看一遍；同一份 `topic_nodes.sql`）。
/// 2026.11.05.1：执笔权的新一份签出时在 `myriad_her_host` 上通知
/// （`agent_lease_grants_issued` 触发器，`persona_log.sql`），各进程据此重读她的心智在哪。
/// 2026.11.05.2：她的节点照共享核心存（站点记忆改用节点 S1）：只追加的节点行
/// `agent_node_rows`、折叠出的头 `agent_node_heads`、记忆放在哪 `agent_node_placements`、
/// 拿不准放哪的收件箱 `agent_node_inbox`（`memory_nodes.sql`，随 004 与
/// `ensure_memory_nodes_tables` 一起建）。开关 `merope_memory_nodes` 默认关，关着时不读不写。
/// 2026.11.05.3：「她住在哪」只看执笔权（D2）：执笔权可以冻住（`agent_lease_grants` 的
/// `holder` 可以为空、加 `move_id`、`how` 加 freeze/thaw）；旧的主机租约 `agent_host_lease`
/// 拆成站点那一份 `agent_her_copy` 和搬家 `agent_her_moves`（`persona_sync.sql`），旧行在
/// `ensure_persona_log_tables` 里拆进三张表后删表（`lease::take_old_lease`）。
/// 2026.11.05.4：她的意图（站点记忆改用节点 S2b）：伙伴交代的本机细节
/// `agent_node_instructions`（交代的那句话、她当下回的一句、交代时的身份与有效授予、
/// 后来怎样了：做了、改成提起、取消），挂在 `node.intent` 行旁边；那句话被忘掉时一起删
/// （`memory_nodes.sql`，随 004 与 `ensure_memory_nodes_tables` 一起建）。开关
/// `merope_memory_nodes` 关着时不判断、不写；只有 `on` 时到点才提起或去做。
/// 2026.11.06.1：别的端上说的私聊话在站点会话里的副本（D6-e）：`agent_messages` 加
/// `origin`（说这句的端）、`log_row`（它是她日志里的哪一行），`log_row` 上的
/// 部分唯一索引（一行只复制一次）；一段别端的话归进站点哪一场会话 `agent_her_segments`（`persona_log.sql`，
/// 随 004 与 `ensure_persona_log_tables` 一起建；两列旧库走通用 ADD）。
/// 2026.11.06.2：她的记录进日志（协议 2 b1）：`agent_her_state_rows` 记每个对象在她日志里
/// 最后一行的摘要，比对时不同就再写一行，站点上没了就写成没了（`persona_log.sql`，随 004 与
/// `ensure_persona_log_tables` 一起建）。
/// 2026.11.06.3：把节点之前记下的搬上节点（站点记忆改用节点 S4）：每跑一次记一行
/// `agent_node_migrations`（只数不写还是真搬、怎么结束的、数了多少写了多少、要问模型那部分
/// 开跑前估了多少花了多少、停下的原因），下次接着跑时只写还没有的；旧表一行不改
/// （`memory_nodes.sql`，随 004 与 `ensure_memory_nodes_tables` 一起建）。
/// 2026.11.06.4：`agent_her_state_rows` 加 `took`（别的端写来、站点已经收进表里的那一行），
/// 同一行只收一次（`persona_log.sql`，旧库走通用 ADD）。
/// 2026.11.06.5：`agent_sync_devices` 加 `app_outdated_at`（她的链接因为它说别的协议把它关掉的时候，
/// 设备页据此说那台设备上的 App 要更新；它下次 hello 被收下就清掉）（`persona_sync.sql`，旧库走通用 ADD）。
/// 2026.11.07.1：同实例私信每人一行：`federation_channels` 的唯一键改成
/// `(channel_id, user_id)`，消息外键换成最后一行频道删除时的触发器
/// （`channel_rows.sql`，随 005 与 `ensure_channel_rows` 一起建）。
/// 2026.11.16.1：私聊每句话的向量 `agent_message_embeddings`，跟着那句话级联删除（随 004 与
/// `ensure_message_embeddings_table` 一起建）。
/// 2026.11.16.2：她被要求忘掉的东西的记号 `agent_forgotten`（记忆记 id、原话记摘要，不存原话），
/// 设备合并时不让它们回来（随 004 与 `ensure_forgotten_table` 一起建）。
/// 2026.11.17.1：她调设备（统一调用）：站长按「设备 × 能力组」的批准 `agent_device_call_groups`
/// （没落过的组按 `calls.defaultApproved`），和每次调用一行的记录 `agent_device_calls`（不存参数、
/// 结果和设备原文，留 30 天）；两张都随设备行级联删除（`persona_sync.sql`，随 004 与
/// `ensure_persona_sync_tables` 一起建）。旧二进制不认识它们也照常启动：比对只查缺的，不查多的。
/// 2026.11.18.1：「现在」的项看过仍成立的记号 `agent_node_kept`（哪条记忆、什么时候听说的；每项留最近
/// 3 条，项被改或结束、记忆被忘或收回、节点被忘时删；不进她的日志），随 004 与
/// `ensure_memory_nodes_tables` 一起建（`memory_nodes.sql`）。旧二进制不认识它也照常启动。
/// 2026.11.18.2：收回的第二次判断 `agent_takeback_check`（哪条记忆、那句话的消息 id、判断到哪一步；不存
/// 原话；只有确认过的收回才在节点上忘掉），随 004 与 `ensure_memory_nodes_tables` 一起建
/// （`memory_nodes.sql`）。旧二进制不认识它也照常启动。
/// 2026.11.19.1：临时主机的代理凭证 `agent_lease_deputies`（发给哪一端、发证时站着的那一任、
/// 服务端发证时钟、到期（微秒）、次序、发证墙钟、设备回执时间），归类她的行时只认这里的记录；
/// 随设备移除和她的租约（同步关闭）一起删，随 004 与 `ensure_persona_log_tables` 一起建
/// （`persona_log.sql`）。旧二进制不认识它也照常启动。
/// 2026.11.20.1：`agent_sync_devices` 加 `link_versions`（它的链接上次说的版本：hello 里的 App，
/// 说过 `link.versions` 之后加上核心、契约和站点的判断；只有名字和数字），设备页据此显示落后、
/// 比站点新、各端不齐（`persona_sync.sql`，旧库走通用 ADD）。旧二进制不认识它也照常启动。
/// 2026.11.26.1：形象的生成任务 `rig_jobs`、它跑过的每一步 `rig_job_steps`、调用方的
/// `Idempotency-Key` `rig_job_keys`（进度、租约、取消、出错、结果放在哪、花费记在账上的哪个 id、
/// 每一步的耗时与算力；`rig_jobs.sql`，随 004 与 `ensure_rig_jobs_tables` 一起建；占位任务的部分
/// 索引带 WHERE，不进 `get_expected_indexes`）。旧二进制不认识它们也照常启动。
/// 2026.11.28.1：形象 API 的租户 `rig_api_tenants`、它们的密钥 `rig_api_keys`（只存带钥匙的
/// 哈希、哈希钥匙的指纹和公开前缀）、配额计数 `rig_api_job_usage`（按 UTC 日）、
/// `rig_api_request_windows`（`rig_api.sql`，随 004 与 `ensure_rig_api_tables` 一起建）。
/// 旧二进制不认识它们也照常启动。
/// 2026.11.28.2：`rig_jobs` 加 `owner_scope`（任务归谁、做出来的东西放在谁那里；旧行和旧二进制
/// 写的行默认 `site`）和 `pipeline_input`（管线自己的输入：哪张图、做成什么；旧行为空）
/// （`rig_jobs.sql`，旧库走同一份文件里的 ADD COLUMN IF NOT EXISTS 和通用 ADD）。旧二进制不认识它们也照常启动。
/// 2026.11.29.1：`rig_api_tenants` 加 `max_pictures` 和 `max_picture_megabytes`（租户自己的交图上限：
/// 最多留几张、合起来最多几 MiB；空着用站点默认）（`rig_api.sql`，旧库走同一份文件里的
/// ADD COLUMN IF NOT EXISTS 和通用 ADD）。旧二进制不认识它们也照常启动。
/// 2026.11.29.2：`rig_jobs` 加 `refunded_at`（租户的任务因平台自己的原因失败、它这期的计数退回去的时候；
/// 只退一次，和写失败在同一个事务里；旧行为空）（`rig_jobs.sql`），`rig_api_tenants` 加
/// `max_refunds_per_period`（租户自己的每期退回上限；空着用站点默认），`ai_cost_ledger` 加 `tenant_id`
/// （这笔调用是替哪个形象 API 租户做的；它的主体记成管这个租户的站点账号，不再是 0；带部分索引
/// `idx_ai_cost_tenant_time`，不进 `get_expected_indexes`）（`rig_api.sql`，旧库走同一份文件里的
/// ADD COLUMN IF NOT EXISTS 和通用 ADD）。旧二进制不认识它们也照常启动。
/// 2026.11.29.3：删站点账号时，`ai_cost_ledger` 里带 `tenant_id` 的行不再跟着删，改记在 0 名下、租户 id 不变，
/// 租户的花费在它的管理账号没了之后也查得到（`user_lifecycle.sql` 的 `delete_user_subject_rows`，每次启动
/// 都会重写）。旧二进制不认识它也照常启动。
/// 2026.11.30.1：形象任务的付费调用记录 `rig_job_calls`（发出去之前先写下、提交：为哪一步、做什么、发给谁、
/// 第几次尝试、没回答时账上记多少估计；回答了、失败了、进程没了还没回答（`unsettled`）），
/// `ai_cost_ledger` 加 `call_id`（这行是哪一笔调用的：一笔一行，估计被迟到的回答替换；带唯一部分索引
/// `idx_ai_cost_call`，没回答的调用的部分索引 `idx_rig_job_calls_sent`，都不进 `get_expected_indexes`）
/// （`rig_jobs.sql`，随 004 与 `ensure_rig_jobs_tables` 一起建，旧库走同一份文件）。旧二进制不认识它们也照常启动。
/// 2026.11.30.2：`rig_job_calls` 加 `runner`（发出它的进程：进程退出时它还没回答的调用记成没结清，不管任务结束没有）
/// （`rig_jobs.sql`，旧库走同一份文件里的 ADD COLUMN IF NOT EXISTS 和通用 ADD）。旧二进制不认识它也照常启动。
/// 2026.12.1.1：`rig_jobs` 加 `run_spec`（重跑一个任务除了输入还要的东西：进程没了的任务据此从记录接着跑）和
/// `deadline_at`（任务所有尝试合起来的时限）、`ended_by`（写下结束的那次跑的进程：丢了回执再写一次时认得出是它自己写的）（`rig_jobs.sql`，旧库走同一份文件里的 ADD COLUMN IF NOT EXISTS
/// 和通用 ADD）。旧二进制不认识它们也照常启动，但会把进程没了的任务直接记成中断、不接着跑。
/// 2026.12.1.2：`rig_jobs` 加 `not_before`（放回去的任务在这之前不接手：退避）和 `lapse_resumes`（因租约过期放回去的次数）
/// （`rig_jobs.sql`，旧库走同一份文件里的 ADD COLUMN IF NOT EXISTS 和通用 ADD）。旧二进制不认识它们也照常启动，
/// 但接手时不等退避、也不限租约过期后的重跑次数。
/// 2026.12.8.1：名字怎么念 `agent_name_readings`（她从聊天里学到、自己查到的读法，只在送去语音的文字里替换；
/// `name_readings.sql`，随 004 与 `ensure_name_readings_table` 一起建）。旧二进制不认识它也照常启动。
/// 2026.12.15.1：记忆加三个可空列：说的事什么时候发生 `agent_memories.happened`、它靠的原话
/// `refs`（`message:<id>`，只记以后写下的，老行不回填）、写它的是哪条写入路径的哪一版 `written_by`
/// （随 004 一起建，旧库走通用 ADD，已有行为空）。旧二进制不认识它们也照常启动。
/// 2026.12.21.1：连到站点的 Figure Studio `figure_studio_keys`（一台一行：名字、密钥的哈希和公开前缀、上次使用；
/// 移除就删行；`figure_studio_keys.sql`，随 004 与 `ensure_figure_studio_keys_table` 一起建）。旧二进制不认识它也照常启动。
/// 2026.12.22.1：记忆加一个可空列 `agent_memories.words_at`：正文和种类上次改的时刻，两端谁的字算数看它
/// （随 004 一起建，旧库走通用 ADD，建列时不回填，以后照她的日志补）。旧二进制不认识它也照常启动。
pub const SCHEMA_VERSION: &str = "2026.12.22.1";

const SCHEMA_LOCK_WAIT_TIMEOUT: Duration = Duration::from_secs(120);
const SCHEMA_LOCK_RETRY_INTERVAL: Duration = Duration::from_millis(250);

pub async fn ensure_schema(db: &DatabaseConnection) -> Result<(), DbErr> {
    // 1. 获取 Advisory Lock。其他实例正在检查时等待，绝不能跳过检查后继续提供流量。
    // Advisory lock 是会话级的，必须在同一条连接上加锁和解锁。
    let guard = AdvisoryLockGuard::acquire(db).await?;

    let result = do_schema_check(db).await;

    // 在同一连接上释放；即使失败，连接归还/关闭时会话级锁也会随之释放
    guard.release().await;

    result
}

/// 持有专用连接的 Advisory Lock 守卫
struct AdvisoryLockGuard {
    conn: sea_orm::sqlx::pool::PoolConnection<sea_orm::sqlx::Postgres>,
}

impl AdvisoryLockGuard {
    const LOCK_ID: i64 = 0x4D59524941445343;

    /// 在专用连接上等待加锁。超时是启动失败，不能当成 schema 已就绪。
    async fn acquire(db: &DatabaseConnection) -> Result<Self, DbErr> {
        let pool = db.get_postgres_connection_pool();
        let mut conn = pool
            .acquire()
            .await
            .map_err(|e| DbErr::Custom(format!("acquire lock connection: {}", e)))?;

        let deadline = Instant::now() + SCHEMA_LOCK_WAIT_TIMEOUT;
        loop {
            let acquired: bool = sea_orm::sqlx::query_scalar("SELECT pg_try_advisory_lock($1)")
                .bind(Self::LOCK_ID)
                .fetch_one(&mut *conn)
                .await
                .map_err(|e| DbErr::Custom(format!("advisory lock query: {}", e)))?;

            if acquired {
                return Ok(Self { conn });
            }
            if Instant::now() >= deadline {
                return Err(DbErr::Custom(format!(
                    "timed out after {}s waiting for schema advisory lock",
                    SCHEMA_LOCK_WAIT_TIMEOUT.as_secs()
                )));
            }
            sleep(SCHEMA_LOCK_RETRY_INTERVAL).await;
        }
    }

    /// 在加锁的同一连接上释放
    async fn release(mut self) {
        if let Err(e) = sea_orm::sqlx::query("SELECT pg_advisory_unlock($1)")
            .bind(Self::LOCK_ID)
            .execute(&mut *self.conn)
            .await
        {
            tracing::warn!("Failed to release advisory lock: {}", e);
        }
    }
}

/// 一条 schema 差异及其修补 DDL。
#[derive(Debug, Clone)]
pub struct DriftItem {
    /// 人类可读标识（`表.列` 或索引名）
    pub label: String,
    /// 补齐它所需的 DDL
    pub ddl: String,
}

/// 期望结构（`expected_schema::get_expected_schema()`）与数据库实际结构的差异。
///
/// # 为什么需要它
///
/// 期望结构在两个地方各写了一遍：`migrations/` 里的 `Table::create`，以及 `schema_check` 的 `TableDef` 列表。
/// 两份定义没有任何机制保证一致。
///
/// 有了这个只读报告，就能在 CI 里断言一件很强的事：
/// **在一个刚跑完 migration 的全新数据库上，drift 必须为空。**
/// 不为空就说明两份定义已经不一致 —— 不需要先做去重，就能立刻止住继续漂移。
#[derive(Debug, Default)]
pub struct SchemaDrift {
    pub missing_tables: Vec<String>,
    pub missing_columns: Vec<DriftItem>,
    pub missing_indexes: Vec<DriftItem>,
}

impl SchemaDrift {
    pub fn is_empty(&self) -> bool {
        self.missing_tables.is_empty()
            && self.missing_columns.is_empty()
            && self.missing_indexes.is_empty()
    }

    pub fn len(&self) -> usize {
        self.missing_tables.len() + self.missing_columns.len() + self.missing_indexes.len()
    }

    /// 缺列/缺索引的 DDL（先列后索引）。缺表不在这里，见 `missing_tables`。
    pub fn ddl_statements(&self) -> Vec<String> {
        self.missing_columns
            .iter()
            .chain(self.missing_indexes.iter())
            .map(|i| i.ddl.clone())
            .collect()
    }

    /// 供 CI 失败信息使用的多行摘要。
    pub fn summary(&self) -> String {
        let mut out = String::new();
        for table in &self.missing_tables {
            out.push_str(&format!("  missing table:  {table}\n"));
        }
        for i in &self.missing_columns {
            out.push_str(&format!("  missing column: {}\n", i.label));
        }
        for i in &self.missing_indexes {
            out.push_str(&format!("  missing index:  {}\n", i.label));
        }
        out
    }
}

/// 只读比对期望结构与实际结构；不执行任何 DDL。
///
/// 缺表记入 `missing_tables`。通用 `ddl_statements` 不建表；部分近期表由后面的
/// `ensure_*` 做 `CREATE TABLE IF NOT EXISTS`。剩余漂移非空则不写 version / 不 ready。
pub async fn report_schema_drift(db: &DatabaseConnection) -> Result<SchemaDrift, DbErr> {
    let mut drift = SchemaDrift::default();

    let existing_tables = get_existing_tables(db).await?;
    let existing_columns = get_all_table_columns(db).await?;

    for table_def in &get_expected_schema() {
        if !existing_tables.contains(&table_def.name) {
            drift.missing_tables.push(table_def.name.clone());
            continue;
        }
        let table_columns = existing_columns.get(&table_def.name);
        for col in &table_def.columns {
            if !table_columns.is_some_and(|columns| columns.contains(&col.name)) {
                drift.missing_columns.push(DriftItem {
                    label: format!("{}.{}", table_def.name, col.name),
                    ddl: generate_add_column_ddl(&table_def.name, col),
                });
            }
        }
    }

    let existing_indexes = get_existing_indexes(db).await?;
    for idx in &get_expected_indexes() {
        if !existing_indexes.contains(&idx.name) && existing_tables.contains(&idx.table) {
            drift.missing_indexes.push(DriftItem {
                label: idx.name.clone(),
                ddl: generate_create_index_ddl(idx),
            });
        }
    }

    Ok(drift)
}

/// 实际执行 schema 检查的内部函数
async fn do_schema_check(db: &DatabaseConnection) -> Result<(), DbErr> {
    // 检查版本是否已应用
    // 修改：即使版本已应用也强制检查，确保 schema 完整性
    let version_applied = is_schema_version_applied(db, SCHEMA_VERSION).await?;

    if version_applied {
        tracing::info!(
            "ℹ️ Schema version {} marked as applied, but performing safety check...",
            SCHEMA_VERSION
        );
    } else {
        tracing::info!(
            "🔍 Schema version {} not applied, checking database structure...",
            SCHEMA_VERSION
        );
    }

    let mut seeded_rows = 0;

    // 1. 同步默认平台种子行（表由 Migrator 创建；此处只补业务目录数据）
    let seeded_platforms = ensure_default_platforms(db).await?;
    if seeded_platforms > 0 {
        seeded_rows += seeded_platforms;
    }

    // Old AI settings move to their new keys before seeding: a
    // seeded default of a new key would read as already chosen.
    let upgraded = crate::services::config_service::ConfigService::upgrade_legacy_ai_settings(db)
        .await
        .map_err(|error| DbErr::Custom(format!("upgrade AI settings: {error:#}")))?;
    seeded_rows += upgraded;
    let dropped = crate::services::retired_configuration::drop_retired_rows(db).await?;
    if dropped > 0 {
        tracing::info!(dropped, "Dropped retired configuration rows");
    }
    // Environment variables are first values only; from here on the
    // database is where settings are read.
    seeded_rows += crate::services::config_service::ConfigService::seed_from_env(db)
        .await
        .map_err(|error| DbErr::Custom(format!("seed settings from env: {error:#}")))?;

    // Seed all runtime configuration keys after the explicit default-open
    // entries have had first refusal, preserving any existing administrator
    // choice via ON CONFLICT DO NOTHING.
    let seeded_config = ensure_default_config(db).await?;
    if seeded_config > 0 {
        seeded_rows += seeded_config;
    }

    // 2/3. 比对期望列与索引（整表创建已不再由 schema_check 兜底）
    let drift = report_schema_drift(db).await?;
    if !drift.is_empty() {
        // 正常情况下这里应该是空的 —— migration 就该产出完整结构。
        // 有内容说明要么是从旧版本升级上来的库，要么 migration 与 `get_expected_schema()` 又漂移了。
        let drift_summary = drift.summary();
        tracing::info!(
            "📝 Schema healer will patch {} item(s):\n{}",
            drift.len(),
            drift_summary.trim_end()
        );
    }
    let ddl_statements: Vec<String> = drift.ddl_statements();

    // 4. 执行所有 DDL
    if !ddl_statements.is_empty() {
        tracing::info!("🔧 Applying {} schema changes...", ddl_statements.len());

        for item in drift.missing_columns.iter().chain(&drift.missing_indexes) {
            let ddl = &item.ddl;
            tracing::debug!("Executing: {}", ddl);
            db.execute_unprepared(ddl)
                .await
                .map_err(|e| DbErr::Custom(format!("schema repair DDL failed: {ddl}: {e}")))?;
        }

        tracing::info!("✅ Applied {} schema changes", ddl_statements.len());
    } else {
        tracing::info!("✅ Database schema is up to date (no changes needed)");
    }
    if seeded_rows > 0 {
        tracing::info!(
            rows = seeded_rows,
            "Seeded or upgraded settings and platform rows"
        );
    }

    // Ongoing heals. Structure older than the support floor came with 0.6.1.
    super::old_rows::rewrite_old_rows(db).await?;
    super::note_slugs::ensure_note_slugs(db).await?;
    crate::services::media::retire_legacy_media(db).await?;
    ensure_agent_tasks_status_check(db).await?;
    ensure_media_sources(db).await?;
    ensure_persona_sync_tables(db).await?;
    ensure_persona_log_tables(db).await?;
    ensure_memory_cues_table(db).await?;
    ensure_message_embeddings_table(db).await?;
    ensure_forgotten_table(db).await?;
    ensure_agent_nodes_tables(db).await?;
    ensure_speech_said_table(db).await?;
    ensure_name_readings_table(db).await?;
    ensure_topic_nodes_tables(db).await?;
    ensure_memory_nodes_tables(db).await?;
    ensure_rig_jobs_tables(db).await?;
    ensure_rig_api_tables(db).await?;
    ensure_figure_studio_keys_table(db).await?;
    // Once: what she said of herself, kept as hers before it was kept by
    // where she said it, goes where she said it. Not worth keeping the site
    // down for: a failure is logged and tried again at the next start.
    if let Err(error) =
        crate::services::agent::memory::unified::sort_out_old_said_of_herself(db).await
    {
        tracing::warn!(%error, "Memory: old rows of what she said of herself not sorted");
    }
    unlink_note_docs_without_article(db).await?;
    drop_retired_columns(db).await?;
    ensure_user_lifecycle(db).await?;
    ensure_conversation_changes(db).await?;
    ensure_federation_foreign_keys(db).await?;
    ensure_channel_rows(db).await?;
    ensure_single_owner(db).await?;

    // 只有所有 repair 都成功且最终只读复核无漂移，才能记录版本并开放服务。
    let remaining_drift = report_schema_drift(db).await?;
    if !remaining_drift.is_empty() {
        return Err(DbErr::Custom(format!(
            "schema still has {} drift item(s) after repair:\n{}",
            remaining_drift.len(),
            remaining_drift.summary().trim_end()
        )));
    }

    // 5. 记录版本已应用
    mark_schema_version_applied(db, SCHEMA_VERSION).await?;
    tracing::info!("📌 Schema version {} marked as applied", SCHEMA_VERSION);

    Ok(())
}

/// Ensure `users.is_owner` exists with exactly one owner row (idempotent).
///
/// Seed priority (when zero owners): id=1 if admin → lowest-id admin → lowest-id user.
/// Multiple owners collapse to the lowest id.
///
/// After exactly one owner is ensured, heals `is_admin = true` on that row.
/// Also creates partial unique index `idx_users_single_owner` (not in
/// `get_expected_indexes` — expression/partial DDL is awkward for the generic
/// index path). Invariant: owner implies admin. Zero users → no-op.
pub async fn ensure_single_owner(db: &DatabaseConnection) -> Result<(), DbErr> {
    // Column may still be missing if DDL failed; that means schema is not ready.
    let col_check = db
        .query_one_raw(sea_orm::Statement::from_sql_and_values(
            sea_orm::DatabaseBackend::Postgres,
            "SELECT 1 AS ok FROM information_schema.columns \
             WHERE table_schema = 'public' AND table_name = 'users' AND column_name = 'is_owner' \
             LIMIT 1",
            vec![],
        ))
        .await?;
    if col_check.is_none() {
        return Err(DbErr::Custom(
            "users.is_owner is missing after schema repair".to_string(),
        ));
    }

    // Collapse multiples before the unique index; otherwise CREATE UNIQUE fails
    // on existing duplicates and the UPDATE never runs.
    db.execute_unprepared(
        "UPDATE users SET is_owner = false \
         WHERE is_owner = true \
           AND id <> (SELECT MIN(id) FROM users WHERE is_owner = true)",
    )
    .await?;

    db.execute_unprepared(
        "CREATE UNIQUE INDEX IF NOT EXISTS idx_users_single_owner \
         ON users ((true)) WHERE is_owner = true",
    )
    .await?;

    // Seed if none — set both is_owner and is_admin so a non-admin pick is still usable.
    let seeded = db
        .execute_unprepared(
            "UPDATE users SET is_owner = true, is_admin = true \
             WHERE id = COALESCE( \
               (SELECT id FROM users WHERE id = 1 AND is_admin = true LIMIT 1), \
               (SELECT id FROM users WHERE is_admin = true ORDER BY id ASC LIMIT 1), \
               (SELECT id FROM users ORDER BY id ASC LIMIT 1) \
             ) \
             AND NOT EXISTS (SELECT 1 FROM users WHERE is_owner = true)",
        )
        .await?;

    if seeded.rows_affected() > 0 {
        tracing::info!("✅ Site owner seeded (users.is_owner + is_admin)");
    }

    // Owner implies admin (heal existing rows that were seeded without is_admin).
    let healed = db
        .execute_unprepared(
            "UPDATE users SET is_admin = true \
             WHERE is_owner = true AND is_admin = false",
        )
        .await?;

    if healed.rows_affected() > 0 {
        tracing::info!(
            "✅ Site owner is_admin healed ({} row(s))",
            healed.rows_affected()
        );
    }

    Ok(())
}

#[cfg(test)]
mod drift_tests {
    use super::SchemaDrift;

    #[test]
    fn missing_table_is_fatal_and_has_no_runtime_create_ddl() {
        let drift = SchemaDrift {
            missing_tables: vec!["users".to_string()],
            ..SchemaDrift::default()
        };

        assert!(!drift.is_empty());
        assert_eq!(drift.len(), 1);
        assert!(drift.ddl_statements().is_empty());
        assert!(drift.summary().contains("missing table:  users"));
    }
}
