[English](models-v4.1.md) · **简体中文** · [返回首页](../README.zh-CN.md)

# Shipwright 4.3 模型和输出语言

## 仓库覆盖与模型用量

打开 `/settings#automation`。作用范围留在全局时，可设置审查和编码的附加提示词，也可按 `provider/model` 录入每百万输入、输出 Token 的美元单价。切换到仓库后，可覆盖提示词、五类任务模型、门禁和 SLO。未覆盖字段沿用全局值。单独启用门禁或 SLO 后，该组参数保存在仓库里，取消勾选并保存即可重新继承。

仓库可对审查和编码分别指定另一家已配置的服务。首次请求遇到网络错误、超时、限流或受支持的服务端临时故障时，备用供应商将收到相应上下文，可能包含源代码、日志或差异。选用前请确认该服务可以处理这些数据。已开始的工具会话不会跨供应商续接。若调整全局模型后主备服务相同，不会重复请求同一家服务。

管理员在 `/jobs` 打开「模型用量」，可按仓库和周期查看各模型请求数、失败率、P95 延迟、输入、输出、缓存和估算费用。无数据的项目显示横线。价格只影响保存后的调用，缓存没有单独折扣。不同协议尝试和备用调用会分别计数。用量记录保留 90 天。

## 代码检索和重排

审查和发布评估复用一次查询向量，同时读取依赖关系、代码、故障与事故记录。代码候选来自 Qdrant 的文本匹配和向量相似度查询。两个来源必须满足相同的项目和版本过滤。按路径和起始行去重并合并排名后，重排模型处理候选片段。重排不可用时保留合并顺序。任一召回服务异常时，使用仍可获得的候选。

修复工具 `search_code` 在当前检出的文件中匹配词项和符号，也可以参考索引推荐的路径。交给模型的代码片段取自当前工作区。向量模型不可用时仍可使用本地检索、glob 和 grep。决策模型只负责分诊和风险判断。

## 在控制台里切换模型

打开「系统设置 → 模型与语言」或 `/settings#models`。管理员可以编辑，其他用户可以查看生效的模型。服务地址和密钥由部署管理。

1. 选择任务。审查和编码可分别选择模型服务、模型 ID 和 API 协议。服务支持模型目录时可点「获取列表」，也可直接输入 ID。
2. 默认用「自动选择」。可点「测试连接」先核对协议与返回值。这个操作会发送一个样例请求，可能计费。测试不含仓库代码，也不会替你保存。
3. 点击「保存更改」。设置持久化到 PostgreSQL。新执行的任务读取已保存的配置，运行中的推理沿用已有配置。如果另一位管理员先保存，页面提示版本冲突，可重新加载后再编辑。
4. 要取消自定义模型，选择相应任务，点「恢复默认」，再点「保存更改」。这样会恢复到部署时提供的值。「撤销修改」只放弃本次未保存的编辑。

| 任务 | 服务类型 | 部署默认值 |
| --- | --- | --- |
| 代码审查 | `llm` | `SHIPWRIGHT_QWEN_BASE_URL`、`SHIPWRIGHT_QWEN_MODEL` 和 `SHIPWRIGHT_QWEN_API_KEY` |
| 编码与修复 | `llm` | `SHIPWRIGHT_MUSE_BASE_URL`、`SHIPWRIGHT_MUSE_MODEL` 和 `SHIPWRIGHT_MUSE_API_KEY` |
| 发布决策 | `decision` | `SHIPWRIGHT_DECISION_URL` 和 `SHIPWRIGHT_DECISION_API_KEY`。`SHIPWRIGHT_DECISION_MODEL` 留空时由服务选择 |
| 向量化 | `embedding` | `SHIPWRIGHT_EMBED_URL`、`SHIPWRIGHT_EMBED_MODEL`，内置服务沿用 `SHIPWRIGHT_MUSE_API_KEY` |
| 结果重排 | `rerank` | `SHIPWRIGHT_RERANK_URL`、`SHIPWRIGHT_RERANK_MODEL`，内置服务沿用 `SHIPWRIGHT_MUSE_API_KEY` |

代码审查和编码优先使用 Responses API，其次尝试 Claude Messages，最后尝试 Chat Completions。自动模式只在所选服务内尝试其他协议。鉴权失败直接返回错误。除非管理员在仓库设置中明确选择备用供应商，否则限流或网络失败也会直接返回错误。工具调用开始后沿用同一协议。若网关只允许特定格式，请直接选定协议。推理强度只随 Responses 请求发送。

发布决策、向量化和结果重排各自需要专用服务。向量化模型切换后，新旧向量分开检索。请到「交付总览」逐个选择仓库并点击「同步索引」。保留 `SHIPWRIGHT_LEGACY_EMBED_MODEL` 指向原始模型，避免用不同模型解释历史向量。仓库索引同步不会批量转换旧的事故和失败记录。

当默认分支提交、向量空间和索引格式都未改变时，同步会直接返回 `unchanged`。若需要修复外部向量存储中的缺失数据，可调用 `POST /api/v2/repos/{pid}/index?force=true` 强制重建。这会重新请求向量服务。切换模型后旧索引按原向量空间清理。

任务中心的用量默认展示任务与检索。服务检查、配置测试和 v4.3 之前的未分类数据可以单独筛选。向量批处理的一次 HTTP 请求可包含多条输入。重复打开服务状态时，模型服务探测结果在同一进程内最多复用 60 秒，配置版本变更后重新获取。

## 决定 MR 内容的语言

- 手动任务用当前 Portal 的语言。客户端通过 `X-Shipwright-Language` 传递 `en` 或 `zh`。其他 API 客户端也可以发送该请求头。
- GitLab 和 GitHub 自动任务按项目读取「按仓库设置」。未单独指定的仓库沿用「仓库默认语言」，初始为英语。更改浏览器语言不会重写仓库设置。
- 语言随任务入队。重试或由另一份 Worker 接手仍使用相同语言。用户可见的提示词要求、评论模板和修复说明按该语言生成，保留代码、路径、日志、原始引文及结构化字段。已有 MR 和历史评论不自动翻译。

## 增加模型服务

如果只是替换现有服务上的模型，在 Portal 里改即可。新增服务或轮换密钥时才需要更新部署。以下为示例，主机名和服务 ID 可替换。

```json
[
  {"id":"team_llm","label":"Team gateway","kind":"llm","url":"https://models.example.com/v1"}
]
```

1. 将 JSON 数组写到 `k8s/config.yaml` 的 `SHIPWRIGHT_MODEL_PROVIDERS_JSON`，保留仍在使用的其他服务。ID 最多 48 个字符，只用小写字母、数字、下划线。ID 不能与内置或已有的服务 ID 重复。服务 URL 不含用户名、密码、查询参数和片段。对生成模型填 API 基础地址，对专用服务填完整接口地址。
2. 在 `cicd-platform` 命名空间的 `shipwright-model-keys` Secret 中增加字段 `TEAM_LLM`。API 和 Worker 会将它读为 `SHIPWRIGHT_MODEL_KEY_TEAM_LLM`。请用现有的密钥管理方式写入该字段，避免将密钥放进 Git、ConfigMap 或浏览器。自建服务也需提供密钥。
3. 应用 ConfigMap 和 Secret 的变更，滚动重启 `cicd-control-plane` 和 `shipwright-worker`，等待所有副本就绪。仅更改环境变量引用的值时，已运行的 Pod 不会自动接收新值。
4. 回到 Portal 中选择新服务，测试后保存。撤下旧服务前，先检查各个任务均已改用可用服务。

## 验证接口

在仓库根目录执行 `(cd frontend && npm ci && node scripts/test-api.cjs)`。这项离线检查将浏览器客户端的请求方法和路径与 Next.js 转发规则、Axum 路由进行比对，也检查任务轮询。模型协议、配置并发写入和自动任务语言的测试见 `src/protocol.rs` 和 `tests/service_roles.rs`。完整命令见 [README](../README.zh-CN.md)。
