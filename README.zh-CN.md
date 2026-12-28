![Shipwright 全 Rust 交付引擎](docs/images/shipwright.gif)

[English](README.md) · **简体中文**　｜　[快速开始](#快速开始) · [使用指南](docs/guide.zh-CN.md) · [模型设置](docs/models-v4.1.zh-CN.md) · [部署运维](docs/operations-v4.zh-CN.md) · [MIT](LICENSE)

# Shipwright

Shipwright 是一套可自托管的 AI 交付平台，核心交付引擎全部使用 Rust 编写。它将历史事故带进代码审查，帮助团队从失败的 CI 任务生成经测试的补丁，并按仓库策略控制发布。支持 GitHub 和 GitLab。

## Rust 架构

同一个 Rust 二进制文件可以分别作为 API、调度器、Worker 和 HTTP 流量路由进程运行。API 接收 Webhook 和用户操作，调度器安排周期任务，Worker 从 PostgreSQL 领取任务，流量路由负责在稳定版和灰度版本间分配请求。Portal 使用 Next.js。

![Portal 与 Git 平台接入 API，调度器和 Worker 通过 PostgreSQL 协作](docs/images/architecture.png)

从一个 Worker 起步。独立任务持续排队时再[增加副本](docs/operations-v4.zh-CN.md)。同一目标上的任务按顺序执行。默认 k3s 配置使用单实例 PostgreSQL。

[API](src/main.rs) · [任务队列](src/queue.rs) · [编码智能体](src/coding_agent.rs) · [流量路由](src/traffic.rs) · [Portal](frontend/src/app)

## 审查时追溯历史

谁调用了这段代码？哪些测试覆盖它？同一文件是否关联过回滚？

![关键词和向量检索合并重排，图谱补充调用关系和历史事故](docs/images/retrieval.png)

Qdrant 提供关键词与向量候选。Shipwright 合并排名、按位置去重，再按需重排。Neo4j 补充依赖关系和事故记录。审查者可以回到提交、文件和行号核对证据，也能看到未完整覆盖的范围。

[混合检索](src/hybrid.rs) · [审查证据](src/review_evidence.rs) · [模型设置](docs/models-v4.1.zh-CN.md)

## 修复时提供验证结果

Decision 服务判断故障类型，仓库策略决定能自动执行哪些操作。临时故障可以重试，代码回归可以生成补丁，证据不足时交给维护者。

![CI 故障分为重试、沙箱验证补丁和人工检查三条路径](docs/images/repair.png)

智能体通过 glob、grep 和符号定位读取当前代码，跨文件修改实现与测试，补丁上下文不匹配时拒绝应用，编辑后在沙箱验证。

| 任务入口 | 写入位置 |
| --- | --- |
| 失败的 CI 任务 | 验证通过后另开修复 PR 或 MR |
| 根据已有审查修复 | 验证通过后直接推送到原请求的源分支 |
| 按验收标准实现需求 | 新建分支并发起 PR 或 MR |

[工具实现](src/workspace_tools.rs) · [CI 自愈](src/healer.rs) · [使用指南](docs/guide.zh-CN.md)

## 发布由团队控制

Decision 模型评估风险，仓库策略规定审批门槛。先核对提交、制品摘要与线上基线，再决定是否批准。

![通过审批后灰度放量，通过持续巡检判断是否回滚](docs/images/release.png)

先分配一小部分 HTTP 流量，观察错误率和延迟，再决定是否全量发布。自动回滚需要启用策略、定时巡检连续超限，并且同一部署存在已验证的历史制品。

[发布门禁](src/decision_gate.rs) · [SLO 巡检](src/slo_watchdog.rs)

## 快速开始

准备独立的本地 PostgreSQL 16 数据库、Rust 1.95 或兼容工具链、Node.js 20、Git、Python 3、OpenSSL 及支持 bcrypt 的 Apache `htpasswd`。以下命令假设当前系统用户可通过默认本地连接创建数据库。请在仓库根目录运行。脚本会迁移指定数据库，并在回环地址启动三个进程。

```bash
createdb shipwright_dev
export DATABASE_URL="postgresql:///shipwright_dev"
export CICD_AUTH_SECRET="$(openssl rand -hex 32)"
hash="$(htpasswd -nBC 12 admin | cut -d: -f2)"
: "${hash:?htpasswd failed}"
export CICD_AUTH_USERS_JSON="$(printf '[{"email":"admin@example.test","role":"admin","password_hash":"%s"}]' "$hash")"
scripts/deploy_local.sh
```

另开终端启动 Portal。

```bash
curl -fsS http://127.0.0.1:8080/health/ready
cd frontend
npm ci
BACKEND_URL=http://127.0.0.1:8080 npm run dev
```

打开 [localhost:3000](http://localhost:3000)，使用 `admin@example.test` 和刚才设置的密码登录。后续启动沿用同一签名密钥。系统不内置管理员。更多选项见 [.env.example](.env.example)。

1. [接入练习仓库](docs/guide.zh-CN.md)，核对 Webhook 投递与索引提交。
2. [选择模型](docs/models-v4.1.zh-CN.md)。审查与编码支持 Responses API、Claude Messages 和 Chat Completions。决策、向量化和重排可分别配置。
3. 在练习仓库运行审查。使用 Kubernetes 沙箱与集群发布前请完成[部署配置](docs/operations-v4.zh-CN.md)。

[运行本地检查](docs/guide.zh-CN.md#进一步阅读) · [MIT 许可证](LICENSE)
