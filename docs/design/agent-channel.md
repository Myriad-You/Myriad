# Agent 运输适配层

当前实现的模块划分、撤销与恢复保证见 [私聊通道生命周期](../development/AGENT_CHANNELS.md)。

外部聊天软件走进站点已经存在的办事流水线，结果回到原来那条聊天。
不是另造一个 bot 大脑，也不是把 Telegram / QQ 的线程 id 漏进 Planner。

通道锁死 **办事（Work）**。聊天（Chat）仍是面板和实时语音的路径，不作为第一版外部 Channel。

代码入口：

- 请求形状：`backend/src/api/agent/types.rs`（`ProcessRequest` / `ProcessContext`）
- 开工函数：`backend/src/api/agent/process.rs`（`start_process_run`）
- 办事分流：`backend/src/services/agent/process_work.rs`
- 流式事件：`backend/src/services/agent/types.rs`（`AgentProgressEvent`）
- 车道：`backend/src/services/agent/queue.rs`（`user:{id}:session:{sid}`）
- 现有 Discord 路由是数据平台 OAuth，不是 Bot：`backend/src/api/discord.rs`

术语见 `CONTEXT.md` 的办事 / 聊天 / 设定。

## 管道

```
平台事件
  → pairing（平台账号 → Myriad Claims）
  → session grammar（平台对话 → ses_…）
  → ProcessRequest { input, context.mode = work, session_id }
  → start_process_run
  → AgentProgressEvent / ApiResponse
  → 通道按 capabilities() 投递
```

`start_process_run` 负责：核对用户、Chat/Work 分叉、保证会话、车道排队、历史、额度、开 run。
通道只负责进出。浏览器和 Agora 语音已经共用这个函数，只换运输。
`backend/src/api/agent/process.rs` 注释：Browser and realtime voice enter the same run lifecycle… Only their event transports differ.

语音是 Chat-only 先例，云端不能自选用户、会话、模型或 Work。
`backend/src/api/speech_conversation.rs`

## 三层不要混

| 层 | 人看见什么 | 代码 | 寿命 |
| --- | --- | --- | --- |
| 会话 | 这一段办事对话 | `agent_sessions`，id 如 `ses_…` | 跨很多句 |
| 一轮 | 这一句正在被处理 | `start_process_run` 开出的 run，有 `runId` | 一句从进到出 |
| 车道 | 同一段对话不要两句同时抢 | `LaneQueue::make_lane_key` | 跟会话走 |

新开一个平台对话 = 新会话。同一对话里下一句 = 旧会话上的新一轮。
`ensure_session` 发现手里的 id 模式对不上，会另开一个，不混历史。
`backend/src/api/agent/sessions.rs`

Chat 插话可以替换上一句还没说完的聊天，**不能取消正在跑的办事**。
办事插话换题走 `POST /api/agent/session/interrupt`，会取消未完成任务。
`backend/src/services/agent/turn.rs`

pairing 和会话是两件事：这个 QQ 号是谁；这个人在这个窗口里对应哪一段 `ses_…`。

## 通道最小接口

```text
ChannelAdapter
  id / capabilities()
  ingest(platform event) -> ProcessRequest + Claims
  session_key(platform conversation) -> session_id
  deliver(AgentProgressEvent | ApiResponse) -> receipt
  ack_policy / typing / split
```

`capabilities()` 必须能表达：

- 入站：text、media、callback/button
- 出站：final text、markdown、image/document、edit / streaming draft
- 交互：clarification、confirmation、waiting_for_input
- 明确不支持：`frontendAction`、performance、outfit、page interact

未声明的能力，core 按不支持处理。碰到确认或 `frontendAction` 不能静默当成功。

不要引入 chat-system / botkit 当依赖。Easybot 是 GPL-3 IM 网关，产品边界不是 Agent，但 QQ 运输实现可以写入本仓库：能力声明、`platform:chat[:thread]` 会话键、被动 `msg_id`/`msg_seq`、文件上传、401/403 永久失败与网络抖动的 Transient/Permanent、出站幂等。组合作品仍是 AGPL-3；从 Easybot 搬来的文件保留 GPL-3 声明与来源。不要把 Easybot 的 REST/WebSocket 网关、计费、插件加载器整仓引进 `Cargo.toml`。
[Easybot](https://github.com/EasyIndie/Easybot)

## 办事出站格式

浏览器订 `POST /api/agent/process/stream`。外部通道订同一条 `AgentProgressEvent` 流。
回程在任务还活着时打专用接口，不是再发一条 `ProcessRequest`。
路由：`backend/src/api/agent/routes.rs`

### 终态 `responseType`

聊天与办事先分流；办事走工具循环（`backend/src/services/agent/process_work.rs`）。

| `responseType` | 含义 | 通道至少要能 | 做不到 |
| --- | --- | --- | --- |
| `answer` | 一句话结束 | 发文本 | 不能接办事 |
| `clarification` | 规划前问清楚，带 `suggestions` | 按钮或让人回复 | 任务不会开始 |
| `task_created` / `task_progress` | 任务还在跑 | 过程事件 | 人会以为卡住 |
| `task_completed` | 配方跑完，内嵌完整 `ApiResponse` | 按字段渲染 | 只说「好了」会丢表/图/动作 |
| `error` | 失败文案 + `code` | 文本 | — |

`ApiResponse` 字段：`backend/src/api/agent/types.rs`

| 字段 | 内容 | 外部通道 |
| --- | --- | --- |
| `message` | 主文案 | 必投 |
| `dataDisplay` | 见下表 | 降级成文本或文件，不能丢 |
| `suggestions` | 后续建议 | 按钮或折进文本 |
| `task` | 任务 id、状态、进度 | 一条进度 |
| `confirmation` | id、风险、过期、待确认步骤 | 没有交互就不要跑会触发确认的任务 |
| `frontendAction` | 导航、开窗、点页面、播歌单 | **浏览器专属**。假装执行等于谎报成功 |
| `performance` | 表情/动作 | 丢弃 |
| `sessionId` | 办事会话 | 自己记，下一句打回同一 lane |

`dataDisplay`：`table` / `chart` / `card_list` / `markdown` / `key_value` / `timeline` / `raw`。
`backend/src/services/agent/types.rs`

### 过程事件

必须处理：`run_started`、`session_created`、`task_created`、`step_started`、`step_completed`（可能带 `imageUrl`、`frontendActions`）、`progress`、`waiting_for_input`、`task_completed`、`error`。

应当处理：`step_retrying`、`summary_token`。

默认丢弃：`thinking_token`、`planner_decision`、`step_debug`、`task_assigned`、`performance_plan`、`merope_state_changed`、`outfit_overlay`（Chat-only）、`music_control`、`session_title_updated`。

`step_completed.frontendActions` 在步骤结束时就要在浏览器执行。通道没有页面，必须当不支持，并让该步失败可见。

### 回程接口

| 人做了什么 | 接口 |
| --- | --- |
| 执行中答题（含敏感操作确认） | `POST /api/agent/tasks/{id}/answer` 或 `.../answer/stream` |
| 浏览器做完一步 | `POST /api/agent/tasks/{id}/frontend-ack`（IM 没有这个表面） |
| 取消 | `POST /api/agent/tasks/{id}/cancel` |
| 办事换题 | `POST /api/agent/session/interrupt` |

`waiting_for_input.questionType`：`confirmation`、`single_choice`、`multiple_choice`、`free_text`、`numeric`、`date`。
`backend/src/services/agent/types.rs`

没有按钮的通道，确认只能靠回复是/否。解析失败必须再问。确认有 `expiresInSeconds`，过期当失败。

### 能力映射

| 能力 | 对应格式 | 缺了 |
| --- | --- | --- |
| `text` | `answer` / `error` / `message` | 不能接 |
| `interactive` | 澄清、确认、单选 | 一遇到确认就失败停住 |
| `free_text_reply` | 自由文本 / 数值 / 日期 | 执行中提问接不住 |
| `typing` | `progress` / `step_*` | 长任务像死了。没有 typing 的通道（QQ）在 `task_created` 时发一条开工提示顶替，`plan_delivery` 按 `DeliveryContext.typing` 分流 |
| `message_edit` 或 `streaming_draft` | `summary_token` | 等 `done` 再整段发 |
| `image` / `document` | `imageUrl`、表格降级 | 只剩一句「好了」 |
| `frontend_action` | `frontendAction` | IM 声明 false；碰到就明确失败 |
| `performance` / `outfit` | 形象事件 | 声明 false，丢弃 |

## 第一平台：QQ 机器人

官方 API v2。[消息收发概述](https://bot.q.qq.com/wiki/develop/api-v2/server-inter/message/overview.html)

QQ 是三种场景三套接口。现在接 **单聊（C2C）** 与 **白名单群聊**（`GROUP_AT_MESSAGE_CREATE`，开通全量模式的另有 `GROUP_MESSAGE_CREATE`）；频道仍未接入。
群被动窗口 5 分钟、默认只收 @；频道 Markdown/按钮要内邀。长任务撑不住。

| | 单聊 | 群 | 频道 |
| --- | --- | --- | --- |
| 入站 | `C2C_MESSAGE_CREATE` | `GROUP_AT_MESSAGE_CREATE` 或全量 `GROUP_MESSAGE_CREATE` | `AT_MESSAGE_CREATE` |
| 出站 | `POST /v2/users/{openid}/messages` | `POST /v2/groups/{openid}/messages` | 子频道消息 |
| 流式 | 有 `.../stream_messages` | 无 | 无 |
| 被动窗口 | 60 分钟 / 同一条最多回 4 次 | 5 分钟 / 5 次 | 5 分钟 |
| 编辑 | 无，只有撤回，发出超 2 分钟不能撤 | 同左 | 有编辑 |

基址：`https://api.bot.qq.com`（业务）、`https://bots.qq.com`（鉴权）。
凭证：AppID + AppSecret 换 access token；旧 Token 已弃用。
传输：Gateway WebSocket 收事件，HTTPS 发消息；发消息要求 WS 在线。
配对：`user_openid` → Myriad 用户。这不是用户 QQ 登录 OAuth。登录用户在账号绑定页生成一次性配对码，发到机器人单聊后落在 `user_identities.provider = qq`。

`msg_type`：

| 值 | 内容 | 办事用处 |
| --- | --- | --- |
| 0 | 文本 `content` | `answer` / `error` / 进度摘要 |
| 2 | Markdown | `dataDisplay` 降级。单聊/群自定义 Markdown 已开放；频道要内邀 |
| 7 | 富媒体，先上传拿 `file_info` | `imageUrl`、文件。单聊和群上传接口不互通，`file_info` 有 TTL |

按钮挂在 Markdown 底下，最多 5×5。单聊/群自定义按钮已开放。
[消息按钮](https://bot.q.qq.com/wiki/develop/api-v2/server-inter/message/trans/msg-btn.html)

- 动作 0：跳转
- 动作 1：回调后台（确认、单选）
- 动作 2：往输入框塞指令

没有 typing。被动回复必须带用户那条 `msg_id`，否则算主动消息。用户可在客户端关掉主动接收。
相同 `msg_id` 可能重复推，用 `msg_seq` 去重；同一条被动回复要递增 `msg_seq`。
流式只在单聊：[流式发送单聊消息](https://bot.q.qq.com/wiki/develop/api-v2/autogen/api/v2_users_user_openid_stream_messages.post.html)

主动消息频控（未认证单聊）：约 5/qps 且 30/qpm，每用户每天 1000 条。数字以官方文档为准，会变。

实现对照 Easybot 的 `easybot-adapter-qq`（统一平台 `getAppAccessToken` + 手写 Gateway）和官方 [bot-node-sdk](https://github.com/tencent-connect/bot-node-sdk) 的 opcode / 关闭码。鉴权走 `https://bots.qq.com/app/getAppAccessToken`（`Authorization: QQBot <token>`），不要用 Node SDK 仍保留的旧 `Bot appID.token` / `api.sgroup.qq.com`。第一刀只订 `GROUP_AND_C2C_EVENT`（`1 << 25`），不订频道 intent。
已知坑：`msg_type: 7` 带空 `content` 会多空行；C2C 不走旧图文混合；群/C2C 不能 edit。

### QQ 单聊能力相对办事格式

| 办事需要的 | QQ 单聊 |
| --- | --- |
| `text` | 有 |
| `markdown` | 有 |
| `interactive` | 有，按钮挂在 Markdown 上；`permission` 绑这个 openid |
| `free_text_reply` | 有，下一句 `C2C_MESSAGE_CREATE` |
| `image` / `document` | 有，上传 + `msg_type: 7` |
| `streaming_draft` | 仅单聊 |
| `message_edit` | 无 |
| `typing` | 无 |
| `frontend_action` | 无，声明 false |

### 第一刀（奥卡姆）

只保证一条链：QQ 单聊进字 → 站点办事跑完 → 同一聊天出字；没人刚发过时，结果还能主动推出去。

必须三块：

1. **工人能连上并收发单聊文本。** 设置里只写 AppID / AppSecret，开关打开后连 Gateway。401/403 停工人。传输用 [`qq-bot-rs`](https://github.com/yenharvey/qq-bot-rs)。
2. **openid 能变成站点用户。** `start_process_run` 需要 `Claims`。第一刀可以是第一句单聊绑给站长，或设置里填死一个 openid。一次性配对码、设置页生成/解除、防双绑 UX 不在这一刀。
3. **办事跑完只回一句终态；没窗口就主动发。** 调已有开工函数，模式锁死办事。过程事件吞掉。确认或 `frontendAction` 失败可见，禁止默认同意。有入站 `msg_id` 且未过期就被动回并递增 `msg_seq`；否则主动发。主动失败不能报成成功。设置页「测一条」按钮不在这一刀。

同一 `msg_id` 不双开。只接 C2C 文本；群、频道、附件、按钮忽略。session key：`qq:{user_openid}` → 绑定后的用户 → 一个 Work 会话。不伪造 `rig_state` / `current_route`。密钥只写。不复用 Discord 数据平台 OAuth。

Easybot 只对照 C2C 收发、被动序号、401/403 与网络抖动；不要整文件搬适配器，不要引进网关进程。能力矩阵、会话键防冒号、文件上传、Markdown 键盘不在这一刀。

可推迟：独立 Channel crate、完整 `capabilities()`、配对码产品面、测试按钮、流式草稿、图、Markdown、按钮回程、通知目录第五个位置。

### 群聊（官方通道）

官方 QQ 机器人在群成员 **@ 机器人** 时收到 `GROUP_AT_MESSAGE_CREATE`；机器人开通了「接收所有消息」的，群里每一条都以 `GROUP_MESSAGE_CREATE` 到达，没开通的收不到没 @ 它的话。全量事件里 `mentions[].is_you` 为真（且不是 @全体成员）才算在叫她，其余的话按「没叫她的话」读，接不接由她决定。同一条 @ 会不会两个事件都推、推了 id 是否相同，腾讯文档没写；id 相同时群聊心智只收一次。`author.bot` 为真的消息一律不收；她自己发的话会不会推回来、带不带这个标记，文档也没写，要真机确认。群事件里 `group_openid` 是群标识，`author.member_openid` 是群内独立身份，与 C2C 的 `user_openid` 不是同一套 ID，因此群成员按群内身份进入「群」这条路，不绑定私聊账号。

- 开关与白名单：`qq_bot_groups_enabled` + `qq_bot_group_ids`（逗号分隔 `group_openid`）。默认关闭；打开后名单为空不参与任何群。
- 入站：正文里 @ 她的标记去掉，@ 别人的换成名字（查不到名字的去掉），@ 全体读作「@全体成员」；正文与图片进入共享群聊心智；同一个 `msg_id` 只处理一次。
- 出站：`POST /v2/groups/{group_openid}/messages`，回复带原消息 `msg_id` 与递增 `msg_seq`。群 `msg_seq` 与 C2C 分开计数；没有原消息时按主动消息发，额度或频率错误只返回失败，不重试。
- 群里发图（表情包）：先传 `POST /v2/groups/{group_openid}/files`（`file_type` 1，`file_data` base64，不直接发出），再以 `msg_type` 7 带 `media.file_info` 发到群消息接口，和文字共用同一条消息的 `msg_seq`。
- 群里的回复只在原消息之后 5 分钟内有效，每条消息最多回 5 次（腾讯的限制）。没叫她的话她隔一会儿才看，正忙或睡着时更久，超过 5 分钟才接的会被拒，只留一条日志。
- 私聊不受影响：C2C 仍走 `/v2/users/{openid}/messages` 与原来的配对 / Work 路径。

## 不要做

- 把 `backend/src/api/discord.rs` 的数据平台 OAuth 复用成 bot token
- 为通道伪造 `rig_state` / `current_route`
- 群或频道作为第一版办事表面
- 在通道里默认同意确认
- 把 Easybot 的网关进程、REST/WebSocket API、计费或 chat-system 引进 Cargo.toml
