# API

Base URL:

- Development（直连后端）: `http://localhost:1103`
- Production（经 proxy）: 与站点同源，例如 `https://yourdomain.com`

路径在两种模式下相同。完整路由以代码为准：`backend/src/router/`。

## Auth

多数管理 / 写接口需要登录后的 **JWT**（`Authorization: Bearer …`，或同源 cookie 会话，视前端调用约定）。

桌面程序 Figure Studio 用站长在设置里生成的钥匙（`Authorization: Bearer mfs_…`），只能看和改站长的形象（`/api/merope/rig` 下的 `edits`、`edit-images`、`versions`、`studio/figures`、`studio/packages`、`studio/connection`），别的接口一概不认它。

| 能力 | 路径前缀 / 说明 |
| --- | --- |
| 健康检查 | `GET /health`（公开，存活）；`GET /ready`（公开，业务就绪，未就绪 503）。经 proxy / 开发代理转发，也可直连 backend。 |
| 本地登录 / 注册 / 改密 | `/api/auth/…`（见 `auth_local`） |
| OAuth / OIDC | `/api/auth/oauth/:slug/*`；provider 列表 `GET /api/auth/oauth/providers` |
| 当前用户 | `GET /api/auth/me` 等 |

详情见 [OAUTH.md](development/OAUTH.md)。

## 常用公开或半公开面

| 区域 | 前缀 | 备注 |
| --- | --- | --- |
| 站点配置（脱敏） | `/api/config` | 写操作需管理员 |
| 资料 / 平台数据 | `/api/profile`、`/api/platforms` 等 | 受模块可见性与权限影响 |
| 图片 / 媒体代理 | `/api/proxy/…` | 热链域名见 `shared/image_proxy_hosts.json` |
| 站点媒体 | `/media/assets/{uuid}/{文件名}`、`/api/media/{id}/content` | 生产经 proxy 转到 **web**（不是 federation-worker）；见 [MEDIA.md](deployment/MEDIA.md) |
| 联邦 | `/.well-known/webfinger`、`/inbox`、`/users/*`、`/api/federation/*`、`/api/admin/federation/*`、`/api/tapp/federation/*`，以及对象解引用 `/activities/*` `/notes/*` `/reports/*` `/tapps/*` `/library/*` `/phantasi/articles/*` | 生产经 proxy 转到 **federation-worker**（不是 web）。精确 `/library` 仍走 SEO/SPA；精确 `/reports` 不再是页面 |
| Agent / 语音 / rig | `/api/agent`、`/api/speech`、`/api/merope/rig`、`/api/tapp/agent/v2/interactions` | 生产经 proxy 转到 **persona-worker** |

## 需管理员的典型面

| 区域 | 前缀 |
| --- | --- |
| 配置写入、用户管理、诊断 | `/api/config`、`/api/admin/…`、`/api/diagnostics` |
| Updater | `/api/admin/updater/*`（经 gateway，浏览器不持有 `UPDATE_TOKEN`） |
| 分析导出等 | `/api/analytics/…`（权限门控） |

## 形象 API

站外开发者调用的那一面，路径在站点的 `/api` 之外：`/rig-api/v1/*`，经 proxy 转到 **web**。只认租户的 API 密钥（`Authorization: Bearer mrk_…`），不认站点的登录态；API 密钥也进不了 `/api/*`。

| 能力 | 路径 | 说明 |
| --- | --- | --- |
| 自己是谁、配额用了多少 | `GET /rig-api/v1/me` | 租户 id、生效的配额、当前用量（含这期占退回次数的任务数 `jobsRefundedThisPeriod`：跑过、因平台原因失败而退回的，按退回发生在哪一期算、不看任务是哪一期开的，和 `refundsPerPeriod` 的上限是同一个数；从没开始过的任务的退回不占次数，不算在内；平台付给服务商多少不给租户看）；响应带 `X-RateLimit-*` |
| 租户 | `GET`/`POST /api/admin/rig-api/tenants`，`GET`/`PATCH`/`DELETE /api/admin/rig-api/tenants/{id}` | 站点管理员；详情里有密钥列表（只有前缀）和用量。删除连同它的密钥、计数、任务记录（这个进程里还在跑的会停下）和它的存储（交来的图、缓存、存档）一起删；`{id}` 不是租户 id 的样子（字母、数字、`_`，最长 40）时答 400 `rig_api_tenant_id_invalid`，什么都不碰；没有这个租户答 404，也什么都不删；哪个管理员删了哪个租户、带走几个任务多少字节，记在服务端日志里；费用账本里它的行留着。租户随它的站点账号一起被删时，后台每十分钟把它留下的任务记录和存储清掉；账本里带租户 id 的行不删，改记在 0 名下、租户 id 不变 |
| 密钥 | `POST /api/admin/rig-api/tenants/{id}/keys`，`DELETE …/keys/{key_id}` | 签发时响应里的 `secret` 只出现这一次（`Cache-Control: no-store`）；删除即吊销 |
| 配额 | `PUT /api/admin/rig-api/tenants/{id}/limits`，`GET`/`PUT /api/admin/rig-api/defaults` | 租户自己的一项为 null 时用站点默认；`defaults` 还带 `tenantsJobsAtOnce`：所有租户的任务合起来同时最多几个（默认 0：站长设之前租户一个任务也不跑；站点自己的任务另算，不被租户占用）；和 `tenantsJobsQueuedMax`：所有租户合起来最多几个任务排队等位子。`GET` 给的是设的值，没设过是 null（用默认：`tenantsJobsAtOnce` 的 4 倍），现在实际生效的数在 `tenantsJobsQueuedMaxInEffect`（只读）；`PUT` 里不带这一项就不动，给 null 恢复默认，给 0 是不排队（没有位子就答 `rig_api_jobs_queue_full`）。读出来的值可以原样写回 |

管理员在租户详情里多看到 `spendThisPeriod`：这期里这个租户的任务向服务商发出的调用，按费用账本（`ai_cost_ledger.tenant_id`）算：`calls`、`failedCalls`、`unsettledCalls`（发出去了、进程没了也没等到回答的调用：token 是估计、没有费用）、`costMicroUsd`（有费用的那些调用之和，单位百万分之一美元；一笔都没有时是 `null`，不是 0）、`callsWithoutCost`（没报费用、不在 `costMicroUsd` 里的调用数）、`callsWithEstimatedTokens`（token 是估计的调用数：回答里没说用量，或者没等到回答）、`inputTokens`、`outputTokens`。一笔调用的费用：服务商在回答里报了的（OpenRouter 的 `usage.cost`）就用它，低于 0 的记 0，超过一笔 50 美元的记 50 美元（服务端日志里各记一次）；没报费用但报了用量的，按站点内置的价目表（`ai_pricing::PRICES`，目前只有 Anthropic 的模型，没有生图模型）算；价目表里没有这个模型的留空，不猜。生图调用的 token 照回答带的 `usage` 记；回答没说用量的，token 按估计记，报了费用的费用照记。账本里这些调用记在管这个租户的站点账号名下，旁边带租户 id，不记成 0；不在任务范围里的生图调用直接不发。**See-through Space 的 GPU 调用不进账本**，所以这个数少算了拆层那部分。只在 `GET /api/admin/rig-api/tenants/{id}` 的 `usage` 里有，`/me` 里没有。

配额按数据库的时钟算。每分钟请求数是固定窗口：每个整分钟从零数起，所以一个租户可以在一分钟的最后几秒用满限额、下一分钟开头再用满一次，两分钟交界处最多连着打出两倍限额。每期任务数按 UTC 日记，一期（一天或一个月）是这期里各天之和。同一地址在 `/rig-api` 上一分钟内被密钥关口拒掉（401/403），或者请求了没有的路径（404），满 60 次后，这一分钟里它那些本会这样被拒的请求都改答 429 `rig_api_ip_rate_limited`；带对的密钥、由接口自己答的 401/403/404 不算在内，也不会被改成 429：没带密钥或密钥形状不对的不查库就拒；形状对的要查一次才知道，这样的查询这个地址一分钟最多 60 次，超出的不查库直接答 429。本进程十分钟内放行过的密钥（最多记一万把）不占这 60 次，所以一个租户在被别人刷爆的地址后面，只要第一次请求在这 60 次之内被放行过，之后就一直能用；带对的密钥的请求只受租户自己的每分钟限额。超了限额的密钥在这一分钟剩下的时间里由本进程直接答 429，不再查库：所以站长调高了限额、或者密钥被吊销、到期、租户被停用之后，这把密钥在每个后端进程上可能还会收到 429，直到当前这一分钟结束。

拒绝都带 `code`：401 `rig_api_key_required` / `rig_api_key_malformed` / `rig_api_key_invalid` / `rig_api_key_revoked` / `rig_api_key_expired`（带 `WWW-Authenticate`），403 `rig_api_tenant_disabled`，429 `rig_api_rate_limited`（带 `Retry-After`；限额为 0 时不带）。任务配额的拒绝（`api::rig_api::job_refused`）是 429 `rig_api_concurrency_limited` 与 `rig_api_job_quota_exhausted`（后者带 `Retry-After`）。

### 任务

租户交一张自己的图，从它做一套转身关键形（`plain`：只拆层；`bust`：拆层，再画左右上下四个转身并拟合），取回结果。v1 不做站立全身（`figure`），也不做重新拟合或载入存档。租户只能用自己交的图：请求里没有任何字段能指到站点的媒体、别的租户的图或站点的人设。

| 能力 | 路径 | 说明 |
| --- | --- | --- |
| 交图 | `POST /rig-api/v1/pictures` | 请求体就是图本身（PNG / JPEG / WebP，按内容认，不看 `Content-Type`）；201 `{"picture":{"id","mediaType"}}`，`id` 是图内容的 SHA-256。同一张图交两次得到同一个 `id` |
| 开任务 | `POST /rig-api/v1/jobs` | `{"picture": "<id>", "make": "plain" \| "bust"}`，别的字段一律拒；可带 `Idempotency-Key`。新开的 202，同一把键、同样的请求再来一次 200 回同一个任务；都是 `{"job": …}` |
| 任务状态 | `GET /rig-api/v1/jobs/{id}` | `{"job": …}`，见下 |
| 取消 | `POST /rig-api/v1/jobs/{id}/cancel` | 200 `{"job": …}`；还在跑的任务 `cancelRequested` 变成 true，几秒内变成 `cancelled`，不等手上这一步做完（在别的进程里跑的，等那边下一次续租时看到，最多约 10 秒）；已经发出的生图调用照样等到回答、照样记账，结果不再用；等着的拆层请求随之断开（Space 那边会不会接着算不在本站控制内）；已经结束的照旧答它的状态 |
| 取结果 | `GET /rig-api/v1/jobs/{id}/result/psd`、`…/result/keys` | 只有 `succeeded` 的任务有：`psd` 是烘焙好的分层 PSD（`image/vnd.adobe.photoshop`，从存着结果的文件直接流出（存档里的，或存档没存成时另放的），支持 `Range`；超出范围答 416 `rig_api_result_range_invalid`；不做条件请求，不会答 304），`keys` 是转身关键形 JSON（`application/json`），格式见下。`Content-Disposition: attachment`，`Cache-Control: no-store` |
| 最近的任务 | `GET /rig-api/v1/jobs?limit=` | `{"jobs": […]}`，最新的在前，默认 20 个，最多 100 |

任务（`job`）：`id`、`picture`、`make`、`status`（`queued` / `running` / `succeeded` / `failed` / `cancelled`）、`stage`（`generating` / `decomposing` / `fitting` / `done` / `failed`）、`progress`（`{"done","total"}`）、`cancelRequested`、`refunded`、`notKept`（成功了、但结果没能存进这个租户的存档（比如磁盘满了）时为 true：这样的结果另放一处，只留到 `resultKeptUntil`（任务结束后 24 小时），之后 `result` 变成 null；连另放也没放成的，只在跑它的那个进程里：这时 `resultKeptUntil` 是 null，取结果从那个进程的内存里整个给出（不支持 `Range`），进程开始下一个任务或重启后就没了、`result` 变成 null）、`resultKeptUntil`（`notKept` 时结果留到什么时候，否则 null）、`servedFromCache`（成功的任务每一步都直接用了这个租户之前的任务留在缓存里的东西，没有向生图服务商或 See-through Space 发任何调用时为 true，比如同一张图做过 `bust` 之后再开 `plain`；这样的任务照样记进这期的任务数）、`createdAt` / `startedAt` / `endedAt`、`error`（失败时 `{"code","message"}`，否则 null；`code` 只有下面几种，`message` 是固定的话，服务商和平台自己的原话不会给租户，记在服务端日志里、带任务 id：`rig_api_job_interrupted`（跑它的进程没了）、`rig_api_job_not_started`（没能开始：排队等过了最晚开始的时刻、排队时租户被停用、或者接手时已经不能照收下时的样子开始而它此前什么也没跑；不记数）、`rig_api_job_picture_unusable`（这张图做不成形象）、`rig_api_job_timed_out`（超过时限被停）、`rig_api_job_cancelled`、`rig_api_job_failed`（平台这边别的原因））、`result`（成功且结果还在时 `{"psd","keys","canvas","placement"}`，否则 null：`psd`、`keys` 是两个路径；`canvas` 是 PSD 和关键形的画布 `{"width","height"}`；`placement` 是交来的图在画布上的位置 `{"x","y","width","height"}`（画布像素，可能带小数），图上的点 (px, py) 在画布上是 (x + px·width/图宽, y + py·height/图高)。`placement` 不是从结果里量出来的：它是按交给 Space 的图的尺寸和画布尺寸、照 Space 的放置规则（等比缩放到画布里、居中；正方形画布先把图补成正方形）算出来的。Myriad 默认的 Space 照这个规则放；站长换成别的 Space、或者 Space 改了放置方式时，它可能对不上，这不在本站控制内。带 EXIF 方向的 JPEG / WebP 先按方向转正再交给 Space（不透明的写成 JPEG，带透明的写成 PNG；转正后超过 Space 收的 32 MB 的，任务失败），所以图宽、图高说的是转正后的；记下这两项之前存的结果、以及存档没存成而另放着的结果没有它们）。

限制：
- 图不超过 10 MiB（`Content-Length` 超了不读就拒，没说长度的读到超了就停），每边 512–8192 像素、总像素不超过 16,777,216，必须能完整解码。图不会被裁掉任何部分，但结果不在图自己的尺寸上：See-through Space 把整张图按一个比例缩放到它的画布里、居中，四周留空（站点默认的 Space 画布是 1088×1664，比如 1086×1448 的图放成 1088×1451、上下各空约 106 像素；不带这个画布的 Space 先把图补成正方形再缩放），PSD 和关键形都在这个画布上，用 `result.canvas` 和 `result.placement` 换算坐标。一个进程同时最多读、验 4 张，一个租户最多占其中 2 个；没轮到的在读请求体之前就答 503 `rig_api_pictures_busy`（带 `Retry-After`）。
- 一个租户留着的图有上限：张数（`picturesKept`，站点默认 20）和合起来的 MiB（`pictureMegabytesKept`，默认 100），和别的配额一样存在租户上、空着用站点默认（`PUT …/limits`、`PUT /api/admin/rig-api/defaults`）。再交一张新的会超就答 429 `rig_api_pictures_full`（`details` 里是现在留着多少、允许多少）；交一张已经留着的图不占新位子。
- 只有排队或在跑的任务留住它们的图（刚结束两分钟内的也不按时间删）。结束了的任务用过的图和没任务用的图一样，最近一次交来过一小时就删；交新图时要腾地方，先删结束了的任务用过的图（交得最早的先删），所以上限只限同时留着的张数，不限一个租户总共能用多少张。每次交新图时先清一遍，另外后台每十分钟清一遍所有租户的，不用等开任务。再交一次同一张图，它的一小时从这次算起。清理和开任务对同一个租户的图用同一把锁（按租户分，不和别的租户、也不和站点的任务排队）：开任务时会在这把锁下确认图还在，所以不会删掉一个任务正要用或正在用的图（被先删掉的，开任务答 404 `rig_api_picture_missing`）。写到一半留下的文件过十分钟也删掉。
- 图的请求体要在 60 秒内传完，中间停顿不超过 15 秒，否则答 408 `rig_api_picture_timed_out`，占的位子马上让出来。
- 开任务时，配额（同时几个、每期几个）和租户合起来的位子（`tenantsJobsAtOnce`）在同一个数据库事务里查：先查键、并入和位子，最后才记数、插任务；任何一步被拒都不记数。`tenantsJobsAtOnce` 默认是 0，站长打开之前一个任务也开不了：答 503 `rig_api_jobs_not_offered`，不带 `Retry-After`（等也没用）。
- `Idempotency-Key` 1–255 个字符，24 小时内有效。同一把键换了请求答 422。
- 任务结束后保留 90 天，同一张图最多留最近 2 个结果；一个租户最多留最近 20 个结果、不超过 90 天，拆层和生图的缓存最多留最近 4 张图的。结果被清掉之后取结果答 `rig_api_result_missing`。
- 开任务、取消的 JSON 请求体最多 4 KiB。
- 拆层在站点配置的 See-through Space 上做：交来的图、转身图和拆层结果要上传到那里。这个 Space 是站点所有调用方（站点自己和每个租户）共用的同一个；传上去的文件在 Space 那边按它自己的方式留着，Myriad 默认的 Space 留到它重启为止，不随任务结束、租户被删或本站的清理而删（站长换成别的 Space 时，留多久看那个 Space 的设置，不在本站控制内）。本站只在租户自己的存储里记它的文件在 Space 上的路径，别的租户和站点读不到。

生命周期：
- 租户们的位子（`tenantsJobsAtOnce`）都占满，或者已经有租户的任务在排队时，配额允许的新任务收下（202），`status` 为 `queued`，轮到它时开始跑；不承诺排第几、什么时候开始，只给 `queued`。有位子空着、也没有任务在排队时，新任务直接开始。收下时就过配额：每分钟请求数、每期任务数、同时任务数都在这时算，排着队的任务算在同时任务数里（所以一个租户排队的任务最多到它的同时任务数）。所有租户合起来、没有位子可去的排队任务有上限（`tenantsJobsQueuedMax`，没设时是 `tenantsJobsAtOnce` 的 4 倍）：排队的任务数减去还空着的位子数（空着的位子是排在前面的任务的，它们只等被接手），新任务排进去会让这个数超过上限就答 429 `rig_api_jobs_queue_full`（带 `Retry-After`）。位子都占满时，这就是排队的任务数到了上限。队列满是在配额之后才判的：这期任务数用完、或同时任务数到顶的租户收到的是各自的配额错误（等队列有空也没用）；被队列满拒掉的请求不记任务数，它的 `Idempotency-Key` 也不留下，之后同一把键可以再开。`tenantsJobsQueuedMax` 设成 0 时，没有位子可去的任务一个也不收：等接手的任务（被放回的、改成 0 之前排进去还没开始的）比空着的位子少，新任务照收，排在它们后面；已经和空着的位子一样多时，新任务答 `rig_api_jobs_queue_full`，直到在跑的任务结束空出位子，或者等着的任务被取消、等过了头（等着的任务被接走不算：它带走了一个空位）。队列里谁能占多少只由各租户的同时任务数（`concurrentJobs`）约束：给某个租户很大的 `concurrentJobs`，它就可以占满位子和整个队列，别的租户这时只能收到 `rig_api_jobs_queue_full`。轮到谁：跑过一半被放回去的任务（已经花过钱）最先，不管是哪个租户的；其余的里，正在跑的任务最少的租户先，同样多的等得最久的先。新来的任务不越过已经在排队的。时限：排队的任务从收下算起最多等 3 小时，到时还没开始的是 `failed`（`rig_api_job_not_started`）；开始跑之后有完整的 3 小时，排队的时间不算在里面。`rig_api_job_not_started` 的任务什么也没跑、没发任何付费调用，这期的计数退回，而且不占每期的退回次数（`refundsPerPeriod`）。除了等过头，这两种情形也是它：排队时租户被停用；接手时已经不能照收下时的样子开始（收下之后部署的版本读不了它记下的缓存版本、拆层的画布或参数变了，或者站长换了生图服务商、模型或 Space），而它的记录里没有任何一次运行留下的东西（没有一步开始过、没有一笔付费调用）。后一种不限于排过队的任务：任务被接手、甚至直接开始之后，什么都还没跑进程就没了、被放回去再接不上的，也算没开始过。付费调用在发出前就记下，所以这样的任务一定没发过付费调用；步骤是开始后一秒左右才写进记录的，进程在第一步开始后不到一秒就没了（或者那时连不上数据库）的任务也会被当成没开始过，这时它可能已经向 Space 发过一次拆层。排队时取消，任务立刻是 `cancelled`，同样退回计数、不占退回次数；已经开始过的任务取消不退。退回的只是任务数：开这个任务和取消它的请求照样算在每分钟请求数里。同一把 `Idempotency-Key` 重发拿回的是那个排队的任务，换了请求体答 422。`tenantsJobsAtOnce` 是 0 时答 503 `rig_api_jobs_not_offered`，不排队。站点自己的任务不排队：站点的位子占满时直接拒。
- 什么时候接手排队的任务：一个进程里有任务结束、或者它收下一个排队的任务时，立刻看一遍有没有轮到的；位子是别的原因空出来的（别的进程的任务结束、跑任务的进程没了、站长调大了 `tenantsJobsAtOnce`），由 web 进程每 15 秒一次的巡查接手（persona-worker 没有这个巡查），这时最多多等 15 秒左右。部署时：排队的任务在数据库里，不属于哪个进程，新进程照样接手；它用的提示词和缓存版本在收下时就记下了。部署时正在跑的任务被放回去，排在所有没开始过的任务前面，新来的任务不会越过它。一个进程同一时刻至多有一趟在看队列：看的过程中又有事件要求看，这一趟结束前会再看一遍，事件不会丢。站长调低某个租户的 `concurrentJobs`（或站点默认值）时，它正在跑的不受影响，新任务照新上限拒（排队的也算在同时任务数里）；它已经在排队的任务不会互相挡住：接手时只数它正在跑的，按新上限一个一个开始。站长调小 `tenantsJobsAtOnce` 时，正在跑的不受影响，排队的等跑着的减到新的大小以下才开始；设成 0 时正在跑的跑完，排队的不会开始，等满 3 小时是 `rig_api_job_not_started`（退回计数），新任务答 `rig_api_jobs_not_offered`。
- 任务第一次开始跑是在收下它的进程里：rig API 的任务在 web 进程里，站点页面的任务在 persona-worker 里。排队的或被放回的任务由先看到它的进程接着跑，不分是谁的任务（比如 persona-worker 跑完自己的任务时那一遍，会接走轮到的、有位子的等待任务，包括租户的）。跑它的进程没了（重启、部署），任务回到 `queued`，由别的（或重启后的）进程当作同一个任务接着跑：只记一次数，已经画好、拆好的从缓存取。已经收到回答的付费调用不会再发；发出去、回答却随那个进程一起丢了的，接着跑时最多再发一次，这一次可能会付两次钱（服务商那边也许已经画了）。进程是正常停下放手的（比如部署），任务立刻接着跑，最多接着跑 3 次；进程没打招呼就没了（租约过期，可能就是这个任务把它弄挂的）的，等 1 分钟再接着跑，只接着跑 1 次，等完这 1 分钟已经赶不上时限的直接是 `failed`（`rig_api_job_interrupted`）。接着跑的任务和第一次一样有时限，时限从任务第一次开始跑算（没排过队的任务就是开任务的时候）、几次合起来算：在时限内没能接着跑完（包括因为中断和等着被接手耽误了时间而超时）、或者接手次数用完了都没跑完的，任务是 `failed`，`error.code` 为 `rig_api_job_interrupted`（平台的失败，按退回规则退回），不是 `turn_keyforms_timed_out`。一张图回答过的付费调用、它画的图却没留下的，也不再发：任务失败，同样算平台的失败。放回 `queued` 等着接手的任务被取消，就直接是 `cancelled`，不再接着跑。接着跑的任务按它开始时的提示词（头部和身体的）和缓存版本找缓存、重画，所以中途换了版本（提示词或缓存格式改了）也不会白白重画已经付过钱的图；新版本读不了它开始时的缓存版本、或者拆层的画布和参数和它开始时不一样的，接手时就是 `failed`（`rig_api_job_interrupted`，平台的失败），什么也不发；记录里没有任何一次运行留下的东西（没有一步开始过、没有一笔付费调用）的任务遇到这种情况是 `rig_api_job_not_started`，不管它排没排过队、是第几次被接手。
- 退回计数只认明确是平台自己的失败：跑它的进程没了；生图服务商没额度、不认站点的密钥、没配好、限了站点的速、或者它那边出错；See-through Space 不在、在启动、没配额、不认站点的令牌、连不上、它那边 5xx、或者给的结果读不了；内部错误、结束写不进去。Space 答 400 或 422、或者拒了这个任务（说的是交给它的东西）算调用方的；Space 答别的 4xx（没有这个接口或 Space、方法或大小它不收：是站点调它的方式不对）算平台的；Space 拒任务时自己的话说明是它自己出了问题（显存或内存不够、模型或权重没加载上、磁盘满），也算平台的。Space 拒任务时没说原因、或者说的话分不出是哪种，算调用方的。别的失败都算调用方自己的，计数不退：服务商拒了这张图（`image_provider_rejected`）、图拆不成或拟合不出来、超时（`turn_keyforms_timed_out`、`see_through_timeout`）、取消。有几种失败调用方可能故意引出、却分不出是不是它引出的（服务商 200 却没给图、处理这张图时进程内部出错、服务商或 Space 忙/限速），仍算平台的，靠上限兜底：每个租户每期最多退回 `refundsPerPeriod` 个（站点默认 5，和别的配额一样可以按租户设；同时结束的几个任务也不会一起越过它；从没开始过的任务的退回不占这个数）。只退一次，任务上 `refunded` 为 true；被当作中断退回、其实它的进程还在跑完了（不管成败）的，会重新记上。已经发出去的服务商调用不管退不退都记在账上。
- 取消只是不再往下做；**已经调用过的生图 / 拆层不退**，算在这个任务里。
- 同一张图同时只能有一个任务在跑。同样的请求会并到正在跑的那个（200，不记数）；换了 `make` 答 409 `rig_api_job_other_running`，`details.jobId` 是正在跑的那个；正在取消的那个不会被并上，也不当作在跑：答 409 `rig_api_job_cancelling`，等它停了再开。同一把 `Idempotency-Key` 重发拿回的是它自己的任务，不另记数。

结果：现在给的是 PSD 和关键形 JSON。关键形是 `{"format": "myriad-turn-keyforms", "version": 1, "keys": …}`：`plain` 的 `keys` 是 `null`，`bust` 的是 `@myriad-you/figure-player/contract` 的 `DocumentTurnKeyforms`（`{canvas: [宽, 高], keyforms: {<family>: {plus, minus, up?, down?}}, …}`，格子在 PSD 的像素里）；形状一改就升 `version`，客户端读之前先认 `format` 和 `version`。这不是 `@myriad-you/figure-player` 能直接载入的包：从 PSD 到包的资产后处理（闭源 figure 的 `figure/src/rig/psdPostprocess.ts`）目前只在浏览器里跑，后端还没有。

错误码：400 `rig_api_picture_invalid` / `rig_api_job_invalid` / `rig_api_idempotency_key_invalid` / `rig_api_query_invalid`（`limit` 不是 1–100 的整数），405 `rig_api_method_not_allowed`，404 `rig_api_picture_missing`（这个租户没有这张图）/ `rig_api_job_missing`（没有这个任务，或不是这个租户的）/ `rig_api_result_part_missing` / `rig_api_result_missing`（结果已经不在了），409 `rig_api_job_not_done`（带 `details.status`）/ `rig_api_job_other_running` / `rig_api_job_cancelling`（都带 `details.jobId`），408 `rig_api_picture_timed_out`，413 `rig_api_picture_too_large`，416 `rig_api_result_range_invalid`，422 `rig_api_idempotency_key_reused`，429 `rig_api_concurrency_limited` / `rig_api_job_quota_exhausted` / `rig_api_jobs_queue_full`（排队等位子的任务满了，带 `Retry-After`）/ `rig_api_pictures_full`，500 `rig_api_internal`，503 `rig_api_jobs_unavailable`（站点没配好生图或拆层服务，或进程正在停）/ `rig_api_jobs_not_offered` / `rig_api_pictures_busy`。

## Tapp / Agent / Phantasi

| 区域 | 文档 |
| --- | --- |
| Tapp REST（含宿主 AI/Agent 路由） | [tapp/REST_API.md](development/tapp/REST_API.md) |
| Tapp 总体 | [TAPP_DEVELOPMENT.md](development/TAPP_DEVELOPMENT.md) |
| Phantasi | `backend/src/api/phantasi`；笔记 RSS `/api/phantasi/notes.xml`（默认关） |
| 博客 | `backend/src/api/blog.rs`；设置与主题 `/api/blog/*`（站长）；静态页 `/blog/*` |
| Agent | `backend/src/api/agent`；人设 / Bot / 心跳 `/agent/settings`；MCP 配置仍在 `/config` 高级 |
| Agent Channel | [私聊通道生命周期](development/AGENT_CHANNELS.md)、[办事运输适配](design/agent-channel.md) |

## 约定

- JSON；错误体随 `AppError` 统一形状（见 `crates/myriad-error`）。
- 生产 CORS 由 `CORS_ORIGINS` 约束；联邦与媒体路径必须由外层 TLS 反代整站放行（见 [PORTS.md](deployment/PORTS.md)）。
- 本文不维护逐字段 OpenAPI；以路由模块与前端 `services/` 调用为准。
