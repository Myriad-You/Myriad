# 本机记忆模型 Mneme Embedding

回忆用的向量可以不走 API，改用和网站一起跑在本机的记忆模型 Mneme Embedding v1（名字取自希腊神话里掌管记忆的缪斯）。它基于 EmbeddingGemma 2，专门训练来挑「这句话要用到她的哪些记忆」。

这是可选项，和 API 向量模型并存。
- 想用本机的，按本文启动服务，在设置里选它。
- 不用的，什么都不用做，照旧用 API 的向量模型。
- 两边随时可以换，换后的回填见[换模型](#换模型)。

模型发布在 Hugging Face：[SomekawaHitomi/mneme-embedding-v1](https://huggingface.co/SomekawaHitomi/mneme-embedding-v1)（Apache 2.0）。

> **契约摘要**
> - 服务在网站所在的机器上，用 CPU 跑，不需要显卡。
> - 只说网站的「提问 / 记忆」两种请求：`mneme-embedding-v1#q`、`mneme-embedding-v1#d`。训练时的前缀由服务自己加，其他模型名一律拒绝。
> - **没有密钥**：只能放在网站自己能到、外面到不了的地方（Docker 私有网络，或 `127.0.0.1`）。不要把端口发布到公网。
> - 第一次启动时，从 Hugging Face 的固定版本下载模型，核对 SHA-256 后才开始服务。之后不再联网。
> - 更新器不管理它：不会替你创建、升级或回滚这个服务。

---

## 需要多少资源

| 项目 | 数值 |
| --- | --- |
| 内存 | 容器里常驻约 1.2 GB（Compose 示例上限 2 GB）；直接运行约 0.7 GB |
| 磁盘 | 模型 1.1 GB，镜像约 2 GB |
| CPU | 有请求时才用；默认最多 2 核 |
| 提问耗时 | 空闲时一句短话：2 核容器（Apple M 系列上的 Docker）约 90 ms；直接在 M 系列 CPU 上约 33 ms |
| 存记忆 | 网站每次最多送 32 条：32 条长记忆在 2 核容器里约 14 秒（网站最多等 30 秒） |

以上是在 Apple M 系列机器上量的。普通云主机的 CPU 通常更慢，提问估计在 0.2 秒左右（没有实测）。存记忆接近 30 秒时，加大 `MNEME_CPUS`。

提问总是排在存记忆前面。存记忆被切成小段，提问最多只等一小段。

## 用 Docker 部署

服务是一个单独的 Compose 项目，接入官方栈的业务网络 `myriad-net`。网站用 `http://myriad-mneme:1107/v1` 找到它，不发布任何端口。

1. 在仓库根目录构建并启动：

   ```sh
   docker compose -p myriad-mneme -f docs/deployment/examples/docker-compose.mneme.example.yml up -d --build
   ```

   改过业务网络名（`MYRIAD_DOCKER_NETWORK`）的，同一个变量也要传给这条命令。想给它更多 CPU 时，设 `MNEME_CPUS`（默认 2，只能填整数）。

2. 等它就绪。第一次启动要下载约 1.1 GB：

   ```sh
   docker logs -f myriad-mneme
   ```

   看到 `selfcheck passed` 和 `serving mneme-embedding-v1 on 0.0.0.0:1107` 就好了，`docker ps` 里会显示 `healthy`。

3. 到网站设置里接上，见[在网站里选用](#在网站里选用)。

模型存在 Docker 卷 `myriad-mneme_mneme-weights` 里，重建容器不会重新下载。

它和主栈共用 `myriad-net`，所以：
- 主栈 `deploy.sh down` 之前，先停掉它：`docker compose -p myriad-mneme -f docs/deployment/examples/docker-compose.mneme.example.yml stop`，否则网络删不掉。
- 主栈的网络重建过以后，对它再执行一次上面的 `up -d`。

## 不用 Docker

网站直接跑在机器上时（见 [NATIVE_DEPLOYMENT.md](./NATIVE_DEPLOYMENT.md)），用 Python 3.12 直接运行同一份服务：

```sh
python3.12 -m venv /opt/myriad-mneme/.venv
/opt/myriad-mneme/.venv/bin/pip install --index-url https://download.pytorch.org/whl/cpu torch==2.14.1 torchvision==0.29.2
/opt/myriad-mneme/.venv/bin/pip install -r docker/mneme/requirements.txt

MNEME_NAME=mneme-embedding-v1 \
MNEME_MODEL_DIR=/opt/myriad-mneme/weights/mneme-embedding-v1 \
MNEME_SHA256=680d945fdad4f5f9a90280b78d6c49b0d283dde6a73e5bdd71d16897ce74b374 \
MNEME_HF_REPO=SomekawaHitomi/mneme-embedding-v1 \
MNEME_HF_REVISION=4266d98e47ccb6adfaca0834a453a6458883563e \
/opt/myriad-mneme/.venv/bin/python -I docker/mneme/server.py
```

- 它只听 `127.0.0.1:1107`。网站里的地址要填 `http://127.0.0.1:1107/v1`。
- 要开机自动运行，用 systemd 或 launchd 守护这条命令。

## 在网站里选用

1. **设置 → AI → 服务商 → 添加服务商**，从预设里选 **Mneme Embedding**。
   - 不需要密钥。
   - 地址：Docker 部署保持默认 `http://myriad-mneme:1107/v1`；不用 Docker 时改成 `http://127.0.0.1:1107/v1`。
2. 在 **向量** 一组里，服务商选这个 Mneme Embedding，模型填 `mneme-embedding-v1`，保存。
   - 「判断与向量」那组不用动，判断仍在原来的服务商上。

站点开了出站代理时，到 **设置 → 高级配置 → 代理绕过列表** 加上 `myriad-mneme`（不用 Docker 时加 `127.0.0.1`），否则请求会被送进代理，连不上。

这里的向量服务商单独选过以后，Mneme Embedding 停了或连不上时，回忆只按字面找，不会退回别的服务商。

## 换模型

换向量模型以后，旧模型算的向量不能和新模型混用。
- 每小时的维护会把在用的记忆补上新模型的向量。
- 补齐之前，还没补到的记忆只能按字面想起。
- 从 Mneme Embedding 换回 API 模型时也一样。

## 升级与删除

- **升级**：新版本的模型会换一个新名字，连同 `MNEME_MODEL_DIR`、`MNEME_SHA256` 和 `MNEME_HF_REVISION` 一起更新。不要在同一个名字下换权重：网站按名字判断向量是否过期，同名换权重后，旧向量不会被重算。
- **删除**：先在设置里把向量换回别的服务商，再执行：

  ```sh
  docker compose -p myriad-mneme -f docs/deployment/examples/docker-compose.mneme.example.yml down -v
  ```

## 出问题时

| 日志 | 原因 |
| --- | --- |
| `weights sha256 … is not MNEME_SHA256 …` | 下载不完整或文件被改过。删掉卷（`down -v`）后重新启动。 |
| 启动时报缺文件（`config.json`、`tokenizer.json` 等） | 第一次下载没下完。删掉卷（`down -v`）后重新启动；不用 Docker 时删掉模型目录重来。 |
| `selfcheck failed` | 依赖版本和 `requirements.txt` 不一致，算出来的向量变了。按镜像里的版本重装。 |
| `gave up q …` | 提问等太久没拿到结果（3 秒），多半是 CPU 不够。加大 `MNEME_CPUS`。 |
| 网站报连不上 | 确认网站和服务在同一个网络里（Docker）或同一台机器上（不用 Docker），地址填对。 |
