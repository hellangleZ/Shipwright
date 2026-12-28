[English](operations-v4.md) · **简体中文** · [返回首页](../README.zh-CN.md)

# Shipwright v4 运维手册

下列命令在 k3s 节点的仓库根目录运行。示例中命名空间为 `cicd-platform`，节点名为 `cicd`。PostgreSQL 单实例，单机部署中数据库和本地备份都依赖这台机器。容器重建可以复用持久卷。磁盘损坏、整机失联时没有跨机自动接管。

## v4.3 升级检查

1. 确认没有正在部署或执行外部写入的任务。在「发布环境」核对旧待审批申请，记录仍需发布的仓库和提交。迁移 `0005_delivery_integrity.sql` 保留原记录并将缺少审批清单的申请置为过期。
2. 在 Worker 上确认待审批镜像可按摘要拉取。Docker Hub 公共镜像支持标签解析。其他支持匿名读取的 HTTPS 仓库可将主机名用逗号分隔写入 Worker 的 `SHIPWRIGHT_OCI_REGISTRIES`。私有镜像请配置 `image@sha256:…`，沿用集群已有拉取配置。
3. 按下文 v4 发布流程升级。确认 Worker、调度器和 API 就绪后再重建 Portal。等待旧 Worker 退出后再发起审批、补发或重建索引。
4. 在「发布环境」核对当前版本、已过期申请和可回滚目标。回滚目标缺少验证快照时，开启 SLO 自动回滚仍无法恢复该版本。不要手填验证时间。部署经过健康检查的后续版本才会产生可用的版本链。
5. 遇到「待核对」先比对集群和数据库记录。若集群已恢复到有快照的旧版本，刷新状态会重新校验并关闭失败尝试。无法验证时应重新部署已确认的版本。审查或修复任务中断时，先核对外部提交和评论，再在任务中心登记结果。

## 运行检查和扩缩容

```bash
k3s kubectl -n cicd-platform get deploy,sts,pvc,cronjob
k3s kubectl -n cicd-platform get pods -o wide
curl -fsS http://127.0.0.1:30080/health/ready
curl -fsS http://127.0.0.1:3000/health/ready
```

`/health/live` 检测进程，`/health/ready` 还会检查 PostgreSQL 主库和调度表。Portal 保留宿主机 3000 和 NodePort 30090，API 为 30080。浏览器原有登录入口不变。Worker 和调度器只在 Pod 内提供健康检查。查看交付总览中的 Worker 心跳、调度器心跳、排队、运行中、待核对和最近 24 小时失败数。超过 35 秒没有新心跳的实例不计入在线数。

| 现象 | 先检查什么 | 常用操作 |
| --- | --- | --- |
| 没有持续排队 | 默认 1 个 Worker、2 个执行槽足够处理独立工作 | 保持默认配置 |
| 独立任务持续排队 | 看 CPU、内存、GitLab 和模型服务吞吐量、数据库连接数 | 增加 Worker 副本，观察积压是否回落 |
| 同一部署或 MR 有多条任务 | 同一目标按顺序执行，检查队首任务状态 | 确认在等待 CI、外部服务还是审批 |
| Worker 重启或失联 | 调度器、租约过期、数据库连接 | 等待租约回收。结果待核对的写入先查外部状态 |
| 定时巡检不更新 | 调度器心跳、SLO 策略、当前预发或生产版本 | 检查 `schedules` 和 `jobs` 最近执行情况 |

```bash
# 扩到两个 Worker，默认共四个并发槽
k3s kubectl -n cicd-platform scale deployment/shipwright-worker --replicas=2
k3s kubectl -n cicd-platform rollout status deployment/shipwright-worker
# 缩容前等运行中的长任务结束
k3s kubectl -n cicd-platform scale deployment/shipwright-worker --replicas=1
```

`k8s/worker.yaml` 不写死 `replicas`，创建时 Kubernetes 默认 1 个。当前没有开启自动扩缩容。修改单个 Worker 并发时，编辑 `k8s/config.yaml` 的 `SHIPWRIGHT_WORKER_CONCURRENCY`，应用清单再执行 `k3s kubectl -n cicd-platform rollout restart deployment/shipwright-worker`。Worker 收到退出信号后停止领单并最多等 100 秒，Pod 终止宽限为 120 秒。长任务中途强制缩容可能使写操作进入待核对。

每个 API、调度器和 Worker 进程的连接池上限默认在 k3s 配置中设为 8。估算容量时把滚动更新的临时副本也算进去。此处 PostgreSQL `max_connections=120`，保留管理、迁移和备份余量。大量任务访问同一个 GitLab 或推理端点时，先确认下游能够承受并发。

### 将来加入新节点

1. 让新节点加入同一个 k3s 集群。检查集群 DNS、Service 路由、GitLab 内网地址、镜像仓库、模型和存储服务能否从该节点访问。`k8s/config.yaml` 里的网桥地址与现有部署相关，跨主机时改为所有节点均可访问的地址。
2. 默认构建只把镜像导入当前节点。可将 `SHIPWRIGHT_REGISTRY` 指向已登录的共享私有仓库再执行 `scripts/build_images.sh`，它会推送后记录摘要。也可使用 `docker save` 和 `k3s ctr images import` 将相同镜像导入每台可调度节点。还要准备沙箱依赖的 Python、Rust、Node、Go 或自定义基础镜像。
3. 用 `source runtime/v4-images.env` 加载镜像引用后执行 `scripts/deploy_k3s.sh`，再按需扩容。通过 `k3s kubectl -n cicd-platform get pods -l app=shipwright-worker -o wide` 确认分布。清单按主机名尽量分散副本，资源不足时允许同机运行。
4. Worker 通过 PostgreSQL 共享队列，工作区使用 Pod 自己的 `emptyDir`。增加 Worker 不复制数据库，也不会改变本地卷的节点约束。跨机数据库容灾需要另外规划副本、切换和独立备份。

## 构建和上线

在已有 GitLab、k3s、Docker 和 Python 3 环境运行。核对 `k8s/config.yaml` 中的地址。`k8s/deployment.yaml` 和 `k8s/worker.yaml` 引用已有的 `cicd-auth-secret`、`cicd-auth-users`、`cicd-oauth-secret`、`cicd-gitlab-secret`、`cicd-a100-secret`。全新集群需要先准备相应的 Secret，键名以清单的 `secretKeyRef` 为准。不要提交真实值。

```bash
k3s kubectl apply -f k8s/namespace.yaml -f k8s/rbac.yaml
scripts/install_postgres.sh
scripts/build_images.sh
source runtime/v4-images.env
scripts/deploy_k3s.sh --check
```

安装脚本首次生成独立的 PostgreSQL 初始化凭据和业务账号，数据库只提供 ClusterIP。不得随意删除 PVC、`shipwright-db` 或 `shipwright-postgres-init`。请用现有密钥管理流程保存恢复所需的凭据。应用通过 `DATABASE_URL` 连接。数据库写入角色为 `shipwright`。

构建使用 `Cargo.lock`、`frontend/package-lock.json`，标签根据参与构建的文件内容计算。内网无法直接拉取 Rust 依赖时，可在网络可用的环境中运行 `cargo vendor --locked --versioned-dirs /path/to/vendor`，将该目录提供给构建节点，用 `CARGO_VENDOR_DIR=/path/to/vendor scripts/build_images.sh` 构建。Docker 基础镜像、APT 和 npm 仍需可用或已缓存。

- **新装或后续 v4 发布**。在上面加载镜像的 shell 执行 `scripts/deploy_k3s.sh`，先运行数据库迁移，发布 Worker、调度器和 API。API 需连续就绪 10 秒。三者均就绪后才更新 Portal。单节点 Portal 独占宿主机端口 3000，重建期间网页会短暂不可用。开始前先验证备份。仅修改 ConfigMap 或 Secret 而镜像未变时，需单独滚动重启使用该配置的 Deployment。Portal 使用固定宿主机端口和 Recreate，更新时可能短暂中断。
- **仅首次从 v3 切换**。先确认没有运行中的审查、修复、部署及灰度操作。`scripts/cutover_v3.sh` 执行预检，包含在空目标库中建表、对 SQLite 一致快照做事务试导入并回滚。准备好短暂停写后执行 `scripts/cutover_v3.sh --switch`。该命令再次预检、停止旧写入进程、等待 Pod 消失、获取最终快照、原子导入并启动 v4，最后创建一次备份任务。若旧库所在节点名不同，设置 `SQLITE_NODE`。切换成功后不再运行此脚本。
- **导入保护**。导入器检查 SQLite、表计数和空目标条件。保留历史，清除不属于同一部署的前驱引用。曾记录销毁又被改写的旧预览先进入 `needs_reconciliation`，由 Worker 核实 Deployment、Service 和 Pod 均不存在后改为 `destroyed`。无法确认的记录留给人工核对。

### 回退边界

`runtime/cutover-<UTC>/deployments.json` 保留旧 API 和 Portal 的配置，`shipwright.db` 是最终一致快照。原库仍在 `runtime/k8s-state/`。快照与原库都包含业务数据，只在受控环境保管。旧服务原先使用 WAL，不能把运行中的主文件单独复制回去。

导入命令失败时脚本会尝试恢复旧 API。确认导入结果和当前写入方后再重试。导入后部署未完成时，在确认数据库已导入后，加载正确的镜像版本，重跑 `scripts/deploy_k3s.sh --imported` 即可续发。v4 开始写入后，优先恢复兼容当前 PostgreSQL 的 v4 版本。直接切回 v3 会遗漏新数据。确需回到 v3 时，先停止 v4 的 API、调度器、Worker，备份 PostgreSQL，核对并处理切换后的写入及外部动作，再按保存的清单恢复旧 Deployment。不得让两代服务同时接收事件。

## 备份和恢复演练

每天 UTC 03:10 执行 `pg_dump -Fc`，在独立的 `shipwright-backups` PVC 保留约 7 天。先检查归档目录可读，再原子改名。只有最新备份成功后才清理过期文件。两个 local-path PVC 各申请 20 GiB，实际余量还取决于宿主机磁盘。应监控备份任务失败、可用空间和最近一次成功时间。

```bash
job=shipwright-backup-$(date +%s)
k3s kubectl -n cicd-platform create job --from=cronjob/shipwright-pg-backup "$job"
k3s kubectl -n cicd-platform wait --for=condition=complete job/"$job" --timeout=1800s
k3s kubectl -n cicd-platform logs job/"$job"
scripts/verify_backup.sh
```

`verify_backup.sh` 把最新归档只读挂载到临时 Job，完整恢复到新建的验证库，打印迁移数及核心表计数，退出时清理验证库和 Job。请将输出与备份时点核对。正式恢复应先暂停写入并另存现状，将已核验的归档恢复到独立目标，确认数据和当前集群状态、处理遗留任务，再切换连接。归档只包含应用数据库，不能恢复 k3s、Secret、制品仓库、GitLab、Qdrant 或 Neo4j。需抗整机损坏时，再把备份同步至独立故障域并演练整机恢复。

## 验收和例行维护

```bash
source runtime/v4-images.env
# 临时测试库和独立测试 Pod，完成后自动删除
scripts/verify_workers.sh
# 两个独立的 Python 混合测试 Job，分别验证失败和成功路径
k3s kubectl -n cicd-platform exec deploy/shipwright-worker -- shipwright-server check-sandbox
# 只列出过期候选
scripts/prune_snapshots.py
```

Worker 测试覆盖 1 到 2 副本、两个调度器同时运行、200 个模拟任务的分配、可重试任务接管、外部写操作过期后转待核对。沙箱检查需要能启动 Python 镜像并提供 pytest。测试分工在一个 k3s 集群中完成，不能证明跨主机网络或主机故障切换。

`scripts/prune_snapshots.py` 默认只列出超过 30 天的候选。手动执行清理前检查集群中没有其他发布方正在改动资源。`--apply` 会再核对数据库和工作负载引用，限于 Shipwright 管理、已终止的历史发布所关联的配置。当前版本、待核对任务、灰度、可回滚的前驱及被工作负载引用的配置均保留。Worker 临时工作区随操作结束清理，沙箱 Job 完成后删除任务及配置。

出现积压或结果不确定时，可只查询任务摘要。`uncertain` 表示执行端无法确认外部动作是否完成。按任务 ID、作用范围和时间对照 GitLab 流水线、MR、部署与审计记录。确认没有生效后才重新发起，避免重复写入。

```bash
k3s kubectl -n cicd-platform exec -i shipwright-postgres-0 -- psql -X -U postgres -d shipwright <<'SQL'
SELECT role,count(*) FROM process_heartbeats
WHERE last_seen>now()-interval '35 seconds' GROUP BY role;
SELECT id,kind,scope,state,attempt,updated_at FROM jobs
WHERE state IN ('queued','running','uncertain') ORDER BY seq LIMIT 50;
SELECT name,due_at FROM schedules;
SQL
```
