'use client';

import React, { useEffect, useState } from 'react';
import Link from 'next/link';
import { ArrowUpRight, BookOpen } from 'lucide-react';
import { AppShell } from '@/components/shell';
import { useI18n } from '@/lib/i18n';

interface ArchNode {
  id: string;
  col: number;
  row: number;
  code: string;
  zhTitle: string;
  enTitle: string;
  sub: string;
  accent?: boolean;
  zhDesc: string;
  enDesc: string;
  protocol: string;
  href: string;
  zhCta: string;
  enCta: string;
}

const ARCH_NODES: ArchNode[] = [
  {
    id: 'git',
    col: 0,
    row: 0,
    code: 'SRC',
    zhTitle: '代码源',
    enTitle: 'Git providers',
    sub: 'GitLab · GitHub',
    zhDesc: '在代码源设置中登记 GitHub 令牌和签名密钥，选择仓库接入。PR 与 Actions 事件可按策略触发审查、修复与预览。在交付总览中接入 GitLab。',
    enDesc: 'Add a GitHub token and webhook secret in Git providers, then connect a repository. PRs and Actions can trigger reviews, repairs and previews according to policy. Connect GitLab from Overview.',
    protocol: 'REST · Webhooks',
    href: '/settings#git',
    zhCta: '管理代码源',
    enCta: 'Manage Providers',
  },
  {
    id: 'auth',
    col: 0,
    row: 1,
    code: 'SEC',
    zhTitle: '登录、权限与通知',
    enTitle: 'Access & alerts',
    sub: 'OAuth2 · LDAPv3 · HMAC',
    zhDesc: '本地账号、GitLab OAuth 或 LDAP 可登录。飞书可按事件订阅审批、审查、自愈、手动回滚和 SLO 告警及回滚结果。',
    enDesc: 'Sign in locally, with GitLab OAuth or LDAP. Subscribe to Feishu events for approvals, reviews, healing, manual rollbacks and SLO alerts or rollback outcomes.',
    protocol: 'OAuth 2.0 · LDAPv3 BER · Feishu Bot v2',
    href: '/settings#integrations',
    zhCta: '配置登录与通知',
    enCta: 'Sign-in & alerts',
  },
  {
    id: 'ctrl',
    col: 1,
    row: 0,
    code: 'CORE',
    zhTitle: '任务与执行记录',
    enTitle: 'Job history',
    sub: 'API · Worker · Scheduler',
    accent: true,
    zhDesc: '在任务中心按仓库筛选，展开任务查看执行事件。先核对外部结果，再记录中断任务的结论。模型用量默认统计任务和检索，服务检查与配置测试可单独查看。',
    enDesc: 'Expand a job for live events. Verify external outcomes before resolving an interruption. Usage defaults to tasks and retrieval. Health checks and configuration tests have separate filters.',
    protocol: 'API · Worker · Scheduler',
    href: '/jobs',
    zhCta: '查看任务中心',
    enCta: 'Open Jobs',
  },
  {
    id: 'slo',
    col: 1,
    row: 1,
    code: 'SLO',
    zhTitle: 'SLO 巡检与回滚',
    enTitle: 'SLO Auto-Rollback',
    sub: 'HTTP Probe + PromQL',
    zhDesc: '探针单列最大耗时。请求 P99 使用 Prometheus 五分钟直方图，至少需要 100 个直方图样本。连续异常时，仅对有已验证快照的版本尝试自动回滚。',
    enDesc: 'Probe latency is the maximum observed. P99 needs 100 histogram samples in five minutes. Automatic rollback requires a verified snapshot.',
    protocol: 'Synthetic HTTP + Prometheus /api/v1/query',
    href: '/releases',
    zhCta: '配置 SLO 阈值',
    enCta: 'Configure SLO',
  },
  {
    id: 'agent',
    col: 2,
    row: 0,
    code: 'AI',
    zhTitle: '审查与编码',
    enTitle: 'Review & Coding',
    sub: 'Models & language',
    accent: true,
    zhDesc: '在「模型与语言」按任务配置服务。审查与编码可指定协议，也可按所示顺序自动选择。测试连接会发送样例请求，可能计费。更换向量模型后请逐仓库重建索引。',
    enDesc: 'Configure services by task. For review and coding, pin a protocol or use the order below. A connection test sends a sample request and may incur charges. Reindex each repository after changing the embedding model.',
    protocol: 'Responses → Claude Messages → Chat Completions',
    href: '/settings#models',
    zhCta: '配置模型与语言',
    enCta: 'Models & language',
  },
  {
    id: 'mem',
    col: 2,
    row: 1,
    code: 'MEM',
    zhTitle: '图谱与策略',
    enTitle: 'Graph & Policy',
    sub: 'Risk & retrieval',
    zhDesc: '图谱根据导入关系推断依赖，动态调用可能缺失。调整共享策略前，检查哪些仓库继承该策略。',
    enDesc: 'Dependencies are inferred from imports. Dynamic calls may be missing. Check which repositories inherit shared policies before editing them.',
    protocol: 'Decision API · Neo4j · Qdrant',
    href: '/memory',
    zhCta: '查看图谱与策略',
    enCta: 'Graph & Policy',
  },
  {
    id: 'k8s-cd',
    col: 3,
    row: 0,
    code: 'K3S',
    zhTitle: '预览与灰度发布',
    enTitle: 'k3s Previews & Canary',
    sub: 'previews / staging / prod',
    zhDesc: '启用灰度后，每 100 次 HTTP 请求按设定比例分流。可填 1% 到 99%。请求体最大 8 MiB，不支持 WebSocket。停止后入口恢复到稳定版本。',
    enDesc: 'Canaries route 1–99 of every 100 HTTP requests to the candidate. Request bodies up to 8 MiB are supported, without WebSockets. Abort restores stable routing.',
    protocol: 'In-Cluster K8s REST API · Scoped RBAC',
    href: '/releases',
    zhCta: '管理 k3s 环境',
    enCta: 'k3s Environments',
  },
  {
    id: 'k8s-sbx',
    col: 3,
    row: 1,
    code: 'JOB',
    zhTitle: '临时测试沙箱',
    enTitle: 'k8s Job Sandbox',
    sub: 'shipwright-sandboxes',
    zhDesc: '沙箱用独立的 Kubernetes Job 运行测试。支持读取 .gitlab-ci.yml 顶层的简单 image 字段，也可指定测试镜像与命令。复杂流水线请在代码平台的 CI 中验证。',
    enDesc: 'Run tests in a Kubernetes Job. The sandbox can read a simple top-level image in .gitlab-ci.yml or use a custom image and command. Verify complex pipelines on the provider.',
    protocol: 'batch/v1 Job · TTL 120s · Capped CPU/Mem',
    href: '/settings#sandbox',
    zhCta: '打开沙箱任务',
    enCta: 'Open Sandbox',
  },
];

type Copy = [zh: string, en: string];

type LessonLink = { href: string; label: Copy };

interface Lesson {
  id: string;
  label: Copy;
  title: Copy;
  before: Copy;
  steps: Copy[];
  example?: Copy;
  check: Copy;
  links: LessonLink[];
}

const reviews: LessonLink = { href: '/reviews', label: ['审查与自愈', 'Reviews & CI'] };
const jobs: LessonLink = { href: '/jobs', label: ['任务中心', 'Jobs'] };
const overview: LessonLink = { href: '/feed', label: ['交付总览', 'Overview'] };
const memory: LessonLink = { href: '/memory', label: ['图谱与策略', 'Graph & Policy'] };
const releases: LessonLink = { href: '/releases', label: ['发布环境', 'Environments'] };
const automation: LessonLink = { href: '/settings#automation', label: ['仓库与提示词', 'Automation'] };

const LESSONS: Lesson[] = [
  {
    id: 'review',
    label: ['读懂审查', 'Review an MR'],
    title: ['这条审查建议值得采纳吗？', 'Does this finding need a fix?'],
    before: ['可以先读一条已有记录。点击「审查」会调用模型，并尝试向代码平台发送评论和检查状态。',
      'Start with an existing review. Selecting Audit calls the model and attempts to post a comment and checks to your Git provider.'],
    steps: [
      ['在「审查与自愈 → MR 审查」选仓库。找到 MR 编号，点击记录上的 GitLab 或 GitHub 链接，检查 SHA 是否与最新提交一致。',
        'In Reviews & CI → MR Audit, select a repository. Find the request and follow its GitLab or GitHub link. Match the review SHA to the latest commit.'],
      ['点「查看详情」。对照文件、行号和变更原文，找一个能触发问题的输入，再看调用方和测试是否已覆盖。',
        'Select Show details. Read the changed line in its file. Find an input that triggers the issue, then check callers and tests.'],
      ['看到「差异未完整覆盖」时，展开「未完整审查的文件」。手动核对遗漏部分，必要时拆小改动后再审。',
        'If the diff is incomplete, expand Files not fully reviewed. Inspect the omissions yourself or split the change and review it again.'],
    ],
    example: ['退款金额必须大于 0。如果代码只在 amount < 0 时报错，输入 0 会怎样？找到实际写入退款记录的位置，检查零金额能否走到那里。',
      'Refunds must be positive. If the code rejects only amount < 0, what happens for 0? Follow the call to see if a zero refund can reach the database.'],
    check: ['能说清哪次提交、哪一行、什么输入会产生什么后果，再决定修复或请维护者确认。',
      'Identify the commit, line, input and consequence. Use that evidence to request a fix or ask the maintainer for clarification.'],
    links: [reviews, jobs],
  },
  {
    id: 'fix',
    label: ['修复已有 MR', 'Fix an MR'],
    title: ['如何在原分支上修复并复审？', 'How do I fix the existing branch and verify it?'],
    before: ['「按审查建议修复」会在验证通过后直接推送到 MR 源分支。先与分支负责人确认。',
      'Apply fixes pushes verified changes to the source branch. Check with the branch owner first.'],
    steps: [
      ['在最新审查记录里核对发现项。若 MR 已更新，先审查最新提交。有冲突时，点「查看冲突文件与原因」了解两边的修改。',
        'Check the latest findings. Review any newer commit first. Select Inspect conflicts to understand overlapping changes.'],
      ['确认要改的内容后，点「按审查建议修复」。在「任务中心」展开记录，查看文件操作、测试和差异检查。',
        'Select Apply fixes when the scope is clear. Expand the job in Jobs to inspect file operations, tests and the final diff check.'],
      ['回到代码平台确认新提交，再核对复审、评论和远端 CI。若已推送但复审未完成，只需对新提交重新审查。',
        'Verify the new commit on the provider, then check its follow-up review, comment and remote CI. If the push succeeded but the review did not, review the new commit again.'],
    ],
    check: ['例如零金额会被拒绝、正数仍能退款，且新提交通过了对应测试。满足团队要求后，再由有权限的成员确认合并。',
      'For example, zero is rejected, positive refunds still work and the tests pass on the new commit. An authorized teammate can merge once team requirements are met.'],
    links: [reviews, jobs],
  },
  {
    id: 'issue',
    label: ['从需求提 MR', 'Issue to MR'],
    title: ['怎样写一条可以验收的需求？', 'How do I turn a request into a testable MR?'],
    before: ['适合小范围改动。提交后，Agent 会尝试从默认分支创建新分支，修改代码、运行测试并发起 MR 或 PR。',
      'Choose a small change. On submission the agent attempts to branch from the default branch, edit the code, run tests and open an MR or PR.'],
    steps: [
      ['在「审查与自愈」选择仓库，切换到「ISSUE → PR」。用标题说清一个目标，例如“拒绝金额为零的退款”。',
        'Choose a repository in Reviews & CI and open ISSUE → PR. Give the request one goal, such as “Reject zero-value refunds”.'],
      ['在「详细描述与验收条件」写出当前行为、预期结果、不能改变的行为和要补的测试。可参考下方示例。',
        'In Specification & acceptance criteria, describe what happens now, what should change, what must stay the same and how to test it.'],
      ['核对表单底部的仓库和目标分支后，点「实现需求并创建 MR」。在任务中心跟踪执行，再打开代码平台上的请求。',
        'Check the repository and target branch below the form. Select Implement and open MR. Follow the job, then open the request on the provider.'],
    ],
    example: ['目前金额为 0 仍会创建退款。请让 0 和负数返回现有参数错误，不写入退款记录。金额为 1 时行为不变。保留错误格式，补齐三种输入的回归测试。',
      'A zero amount currently creates a refund. Reject zero and negative amounts with the existing validation error and write no refund. Preserve behavior for 1 and the error format. Add tests for all three inputs.'],
    check: ['核对基准提交、实现、测试和远端 CI。如果只确认了分支推送，先到代码平台检查是否已有 MR，避免重复提交。',
      'Check the base commit, implementation, tests and remote CI. If only a branch push is confirmed, look for an existing request before trying again.'],
    links: [reviews, jobs],
  },
  {
    id: 'ci',
    label: ['排查 CI 失败', 'Diagnose CI'],
    title: ['这次失败应该重试还是改代码？', 'Should I retry the job or change the code?'],
    before: ['「检查任务」只读取失败项。「自愈」可能触发重试或创建修复 MR，取决于仓库策略。',
      'Check jobs lists failures. Heal may retry a job or open a fix MR, depending on repository policy.'],
    steps: [
      ['在「审查与自愈 → CI 自愈」选择仓库，对照提交和流水线编号，点「检查任务」。',
        'In Reviews & CI → CI Heal, select the repository. Match the commit and pipeline number, then select Check jobs.'],
      ['对照代码平台的任务日志。依赖下载超时可能是临时故障。同一输入反复触发断言失败时，先核对代码与预期。',
        'Read the job log on the provider. A dependency download timeout may be temporary. A repeatable assertion failure calls for checking the code against the requirement.'],
      ['要交给系统处理时，点对应失败项的「自愈」。查看诊断、重试记录或修复 MR。需要单独复现时，可在沙箱任务中指定版本、镜像和命令。',
        'Select Heal on the relevant failure to request a diagnosis and action. Check for a retry or fix MR. To reproduce separately, choose the revision, image and command in Sandbox.'],
    ],
    check: ['在代码平台确认原失败项重试成功，或修复 MR 的新流水线通过。沙箱通过后仍要看远端 CI。',
      'Confirm the original job passed on retry or that the fix MR passed its own pipeline. Always check remote CI after sandbox tests.'],
    links: [reviews, { href: '/settings#sandbox', label: ['沙箱任务', 'Sandbox'] }],
  },
  {
    id: 'search',
    label: ['定位代码', 'Find code'],
    title: ['只知道故障现象，如何找到相关代码？', 'How can I find the code behind a symptom?'],
    before: ['检索读取仓库索引。修改前请对照目标分支上的实际代码，尤其是刚提交的文件。',
      'Search uses the repository index. Check the actual target branch before editing, especially for recent changes.'],
    steps: [
      ['在「图谱与策略」选择仓库，找到「混合检索与重排」，选择「代码库」。输入函数名或报错内容，点「检索」。',
        'In Graph & Policy, choose a repository. Under Hybrid search and reranking, choose Code, enter a symbol or error message and select Search.'],
      ['再用一句话描述现象，勾选 RERANK 后检索。关键词适合找名称，向量可以找到用词不同的相关实现，重排会比较候选片段。',
        'Try describing the symptom and enable RERANK. Keywords find exact names, vectors surface related code with different wording, and reranking compares the candidates.'],
      ['查看每条结果的来源、路径和行号。在代码平台打开上下文，核对调用者、校验逻辑和相关测试。',
        'Inspect the source label, file and line range on each result. Open the surrounding code on the provider to check callers, validation and tests.'],
    ],
    example: ['先搜实际函数名，例如 validate_refund，再搜“零金额也会生成退款记录”。比较两次结果，找出哪条路径真正写入了数据。',
      'Try a real symbol such as validate_refund, then “a refund is created for a zero amount”. Compare the results to locate the actual write.'],
    check: ['无匹配时，到「交付总览」核对默认分支的索引提交，必要时点「同步索引」。重排不可用时可继续查看原检索顺序。',
      'No matches? Compare the indexed SHA in Overview with the default branch and use Sync index if needed. If reranking is unavailable, inspect the retrieval order.'],
    links: [memory, overview],
  },
  {
    id: 'connect',
    label: ['接入仓库', 'Connect a repo'],
    title: ['如何让仓库接收事件并支持检索？', 'How do I connect a repository for events and search?'],
    before: ['由有权限的成员操作。接入会尝试登记 Webhook 并排队建索引。先确认团队允许的模型服务和自动化范围。',
      'An authorized teammate should connect the repository. This registers a webhook and queues indexing. Check the approved model services and automation scope first.'],
    steps: [
      ['使用 GitLab 时，打开「交付总览 → 接入仓库」，根据命名空间找到项目，点「一键接入」。',
        'For GitLab, open Overview → Connect repository. Match the project namespace and select Connect.'],
      ['使用 GitHub 时，在「系统设置 → 代码源」通过安全连接添加 API 地址、仓库令牌和独立 Webhook 密钥。输入 owner/repo，点「接入 GitHub 仓库」。',
        'For GitHub, use a secure connection to add the API URL, scoped token and separate webhook secret in Settings → Git providers. Enter owner/repo and select Connect GitHub repository.'],
      ['在「交付总览」选中仓库，分别查看 Webhook 和已索引的提交。自动任务未触发时，先检查代码平台的事件投递记录。',
        'Select the repository in Overview and check the webhook and indexed commit separately. If automatic tasks are missing, inspect webhook deliveries on the provider.'],
    ],
    check: ['确认仓库已出现、Webhook 已关联，且索引对应预期的默认分支提交。索引仍在排队时可到任务中心查看进度。',
      'Confirm the repository appears, its webhook is linked and the index points to the expected default branch commit. Check Jobs for queued indexing work.'],
    links: [overview, { href: '/settings#git', label: ['代码源', 'Git providers'] }, jobs],
  },
  {
    id: 'language',
    label: ['语言与提示词', 'Language & prompts'],
    title: ['如何让自动评论遵循团队语言和审查要求？', 'How do I set the language and review rules for my team?'],
    before: ['手动任务使用提交时的界面语言。GitLab 和 GitHub 自动任务默认使用英语。历史评论与已排队任务保留原语言。',
      'Manual tasks use your portal language at submission. GitLab and GitHub automation defaults to English. Existing comments and queued jobs keep their language.'],
    steps: [
      ['在「系统设置 → 模型与语言 → 输出语言」展开「按仓库设置」。选择要调整的仓库和语言，点「保存更改」。',
        'In Settings → Models & language → Output language, expand Per-repository settings. Choose the repository language and save your changes.'],
      ['在「仓库与提示词」选择同一仓库，分别填写审查与编码要求并保存。范围为全局时，改动会影响继承默认值的仓库。',
        'In Automation, select the same repository. Save separate review and coding instructions. Global edits affect repositories that inherit the defaults.'],
      ['检查下一条自动审查的说明和评论。要更换服务时，先检查代码可以发往哪些供应商。「测试连接」会发出一次可能计费的样例请求。',
        'Check the next automatic review and comment. Before changing providers, confirm where code may be sent. A connection test sends a sample request and may incur charges.'],
    ],
    example: ['审查要求可以写“涉及退款时检查金额边界和重复请求”。编码要求可以写“沿用已有错误类型，为边界值补测试”。',
      'For reviews, ask the agent to check refund limits and duplicate requests. For coding, ask it to reuse the existing error type and test boundary values.'],
    check: ['在中文界面手动审查，同时让仓库自动评论保持英文，是两项独立设置。更换向量模型后记得为每个仓库同步索引。',
      'For example, you can review manually in Chinese and keep automatic comments in English. Sync each repository index after changing the embedding model.'],
    links: [{ href: '/settings#models', label: ['模型与语言', 'Models & language'] }, automation],
  },
  {
    id: 'deploy',
    label: ['预发与灰度', 'Stage a release'],
    title: ['怎样从验证一个提交走到灰度发布？', 'How do I take a verified commit through a canary?'],
    before: ['「门禁评估并发布」可能直接部署。练习时只查看已有记录，实际操作前确认发布权限和目标环境。',
      'Evaluate & deploy can deploy immediately. Practice with an existing record. Confirm permissions and the target environment before acting.'],
    steps: [
      ['在「发布环境」核对仓库、staging、提交、镜像、端口和健康路径。远端 CI 通过后提交预发，待环境就绪再验证关键业务。',
        'In Environments, check the repository, staging environment, commit, image, port and health path. Deploy to staging after CI passes and verify key workflows once ready.'],
      ['批准前检查线上基线、目标提交、镜像摘要和 CI。若申请过期，核对当前线上状态后重新提交。',
        'Before approval, compare the live baseline, requested commit, image digest and CI. If the request expires, check the current version and submit a new request.'],
      ['已有稳定版本时，可先将 1% 到 99% 的普通 HTTP 请求引向候选版本。观察错误率和延迟，异常时终止灰度，验证通过后再全量晋升。',
        'With a stable version serving traffic, route 1–99% of ordinary HTTP requests to a candidate. Watch errors and latency. Abort on regressions or promote after verification.'],
    ],
    check: ['首次分流和全量晋升各自执行门禁。待审批时不会执行对应操作。发布后核对当前版本、应用健康和已验证的回滚目标。',
      'Starting and promoting a canary each run release checks. Pending approval pauses that action. Verify the live revision, application health and eligible rollback target afterward.'],
    links: [releases, jobs],
  },
  {
    id: 'slo',
    label: ['巡检与恢复', 'Check health'],
    title: ['服务异常时，怎样判断能否回滚？', 'How do I know whether rollback is available?'],
    before: ['「立即巡检」只查看本次读数。确认回滚会改变运行版本，操作前先核对环境和目标制品。',
      'Run checks reads current metrics. Confirming a rollback changes the live version. Verify the environment and target artifact first.'],
    steps: [
      ['在「发布环境」找到当前环境和版本。查看健康状态，以及是否列出「已验证回滚目标」。有活动灰度时先评估是否终止灰度。',
        'Find the active environment and revision in Environments. Check health and look for a verified rollback target. If a canary is active, consider aborting it first.'],
      ['查看 SLO 巡检记录、阈值和连续超限次数。只有定时巡检累计异常。自动回滚还要求功能已启用、无活动灰度、版本匹配且历史制品可用。',
        'Check the service objectives, recent samples and consecutive breaches. Only scheduled checks count. Automatic rollback also requires an enabled policy, no active canary, a matching revision and a verified artifact.'],
      ['需要手动恢复时，由授权成员核对目标并填写原因。恢复后重新探活并验证业务，在「图谱与策略」为该仓库记录事故和处理过程。',
        'For manual recovery, an authorized teammate verifies the target and records a reason. Probe again, verify the application and record the incident in Graph & Policy.'],
    ],
    check: ['若显示「待核对」，先对照实际工作负载、入口和镜像，再到任务中心登记结果。登记本身不会重复执行任务。',
      'For an uncertain job, verify the live workload, route and image before an administrator records the result in Jobs. Recording a result does not rerun the job.'],
    links: [releases, jobs, memory],
  },
];

const RBAC_MATRIX = [
  { role: 'viewer', zh: '只读访客', en: 'Read-only', perms: [false, false, false, false, false, false] },
  { role: 'developer', zh: '研发工程师', en: 'Developer', perms: [true, false, true, false, false, false] },
  { role: 'maintainer', zh: '仓库维护者', en: 'Maintainer', perms: [true, true, true, false, true, false] },
  { role: 'release_manager', zh: '发布负责人 / SRE', en: 'Release Mgr / SRE', perms: [true, true, true, true, true, false] },
  { role: 'admin', zh: '平台管理员', en: 'Platform Admin', perms: [true, true, true, true, true, true] },
];

const CHECKLIST_ITEMS = [
  { id: 'sha', zh: '能对照提交号，确认审查对应当前改动', en: 'I can match a review to the latest commit.' },
  { id: 'evidence', zh: '能用一条输入验证发现项，指出还需要哪些测试', en: 'I can reproduce a finding and name a missing test.' },
  { id: 'branch', zh: '知道操作会写回原分支，还是创建新 MR', en: 'I know when a fix updates a branch or opens a new MR.' },
  { id: 'ci', zh: '会分别核对分支提交、复审结果和远端 CI', en: 'I can verify the push, follow-up review and remote CI separately.' },
];

export default function GuidePage() {
  const { lang, t } = useI18n();
  const [selectedArch, setSelectedArch] = useState('agent');
  const [topic, setTopic] = useState('review');
  const [checked, setChecked] = useState<Record<string, boolean>>({});

  useEffect(() => {
    const readTopic = () => setTopic(window.location.hash.slice(1));
    readTopic();
    window.addEventListener('hashchange', readTopic);
    try {
      const saved = localStorage.getItem('shipwright_guide_checklist');
      if (saved) setChecked(JSON.parse(saved) || {});
    } catch {}
    return () => window.removeEventListener('hashchange', readTopic);
  }, []);

  function toggleCheck(id: string) {
    const next = { ...checked, [id]: !checked[id] };
    setChecked(next);
    try { localStorage.setItem('shipwright_guide_checklist', JSON.stringify(next)); } catch {}
  }

  const archInfo = ARCH_NODES.find((n) => n.id === selectedArch) || ARCH_NODES[2];
  const lesson = LESSONS.find((item) => item.id === topic) || LESSONS[0];
  const doneCount = CHECKLIST_ITEMS.filter((c) => checked[c.id]).length;

  // Coordinates for 4-column × 2-row interactive SVG architecture schematic
  const colX = [24, 262, 500, 738];
  const rowY = [54, 152];
  const boxW = 204;
  const boxH = 68;
  const nodePos = (id: string) => {
    const n = ARCH_NODES.find((x) => x.id === id)!;
    return { x: colX[n.col], y: rowY[n.row] };
  };
  const archLinks: Array<[string, string, string]> = [
    ['git', 'ctrl', '#a1a1aa'],
    ['auth', 'ctrl', '#ff4d00'],
    ['ctrl', 'agent', '#ff4d00'],
    ['ctrl', 'mem', '#38bdf8'],
    ['slo', 'mem', '#ff4d00'],
    ['agent', 'k8s-sbx', '#22c55e'],
    ['ctrl', 'k8s-cd', '#22c55e'],
    ['k8s-cd', 'slo', '#f59e0b'],
  ];

  return (
    <AppShell>
      <div className="space-y-6">
        <div className="space-y-2">
          <h1 className="text-xl sm:text-2xl font-semibold tracking-tight flex items-center gap-2">
            <BookOpen className="h-5 w-5 text-[var(--sw-accent)]" />
            {t('Shipwright 使用指南', 'Shipwright user guide')}
          </h1>
          <p className="text-sm leading-6 text-[var(--sw-muted)]">
            {t('第一次使用？选一条已有的审查记录，跟着示例练习。GitLab MR 和 GitHub PR 都在「MR 审查」里。',
              'New here? Practice with an existing review. You’ll find both GitLab MRs and GitHub PRs under MR Audit.')}
          </p>
        </div>

        <section className="sw-panel grid min-w-0 lg:grid-cols-[15rem_minmax(0,1fr)]">
          <nav className="p-3 grid grid-cols-2 sm:grid-cols-3 lg:block lg:space-y-1 gap-1 border-b lg:border-b-0 lg:border-r border-[var(--sw-line)]"
            aria-label={t('按任务选择指南', 'Choose a task')}>
            {LESSONS.map((item, index) => (
              <a key={item.id} href={`#${item.id}`}
                aria-current={lesson.id === item.id ? 'location' : undefined}
                className={`min-w-0 flex items-center gap-2.5 px-2 sm:px-3 py-2 min-h-11 rounded-md text-sm hover:bg-[var(--sw-recess)] ${
                  lesson.id === item.id ? 'bg-[var(--sw-active)] font-semibold text-[var(--sw-accent)]' : 'text-[var(--sw-ink)]'
                }`}>
                <span aria-hidden="true" className="hidden sm:inline font-mono text-xs opacity-75">{String(index + 1).padStart(2, '0')}</span>
                {t(...item.label)}
              </a>
            ))}
          </nav>
          <article aria-live="polite" aria-labelledby="lesson-title" className="min-w-0 flex flex-col gap-4 p-4 sm:px-7 sm:py-6">
            <div className="space-y-2">
              <h2 id="lesson-title" className="font-semibold text-lg leading-7">{t(...lesson.title)}</h2>
              <p className="text-sm leading-6 text-[var(--sw-muted)]">{t(...lesson.before)}</p>
            </div>
            <ol className="space-y-3">
              {lesson.steps.map((step, i) => (
                <li key={i} className="flex gap-3 leading-6 text-sm">
                  <span aria-hidden="true" className="h-6 w-6 shrink-0 flex items-center justify-center rounded-md bg-[var(--sw-recess)] text-[var(--sw-accent)] font-mono text-xs">{i + 1}</span>
                  <span>{t(...step)}</span>
                </li>
              ))}
            </ol>
            {lesson.example && (
              <aside className="bg-[var(--sw-recess)] border-l-2 border-[var(--sw-accent)] py-3 px-4 text-sm leading-6">
                <h3 className="font-semibold text-[var(--sw-accent)]">{t('示例', 'Example')}</h3>
                <p>{t(...lesson.example)}</p>
              </aside>
            )}
            <div className="text-sm leading-6">
              <h3 className="font-semibold">{t('如何确认结果', 'Check the outcome')}</h3>
              <p>{t(...lesson.check)}</p>
            </div>
            <div className="mt-auto flex flex-wrap items-center gap-2 pt-1">
              {lesson.links.map(({ href, label }, i) => (
                <Link key={href} href={href} className={`${i === 0 ? 'sw-btn-signal' : 'sw-btn-ghost'} px-3 py-2`}>
                  {t(...label)} <ArrowUpRight aria-hidden="true" className="h-3.5 w-3.5" />
                </Link>
              ))}
            </div>
          </article>
        </section>

        <div className="grid grid-cols-1 xl:grid-cols-2 gap-5">
          <section className="sw-panel p-4 sm:p-5">
            <div className="flex items-center justify-between gap-2">
              <h2 className="font-semibold">{t('审查前的自测', 'Review skills checklist')}</h2>
              <span className="font-mono text-sm text-[var(--sw-accent)]" aria-live="polite">{doneCount}/{CHECKLIST_ITEMS.length}</span>
            </div>
            <p className="text-xs text-[var(--sw-muted)] mt-2 mb-3">{t('勾选结果仅保存在此浏览器中，不会提交任务。', 'Check marks are stored in this browser and never submit jobs.')}</p>
            <div className="divide-y divide-[var(--sw-line)]">
              {CHECKLIST_ITEMS.map(item => (
                <label key={item.id} className="flex gap-3 items-start py-2.5 text-sm cursor-pointer">
                  <input type="checkbox" className="mt-0.5 shrink-0 w-4 h-4 accent-[#ff4d00]"
                    checked={!!checked[item.id]} onChange={() => toggleCheck(item.id)} />
                  {t(item.zh, item.en)}
                </label>
              ))}
            </div>
          </section>

          <section className="sw-panel p-4 sm:p-5">
            <h2 className="font-semibold">{t('遇到这些提示时', 'When a job needs attention')}</h2>
            <dl className="mt-3 space-y-3 text-sm leading-6">
              <div>
                <dt className="font-semibold">{t('未成功回写', 'Not delivered')}</dt>
                <dd>{t('先检查代码平台。若最新审查的提交未变，点「仅补发失败项」即可沿用审查结果。',
                  'Check the provider. If the latest review still matches the commit, select Retry undelivered updates to reuse the review.')}</dd>
              </div>
              <div>
                <dt className="font-semibold">{t('门禁已阻断', 'Merge blocked')}</dt>
                <dd>{t('检查失败项和冲突，处理后重新审查。合并还需要对应仓库的权限。',
                  'Resolve failed checks and conflicts, then run another review. Merging also requires repository permission.')}</dd>
              </div>
              <div>
                <dt className="font-semibold">{t('待核对', 'Uncertain')}</dt>
                <dd>{t('在任务中心展开事件，对照外部提交、评论或环境。请管理员登记实际结果，避免重复推送或部署。',
                  'Expand the job and verify the actual commit, comment or deployment. Ask an administrator to record the result to avoid duplicate writes.')}</dd>
              </div>
            </dl>
          </section>
        </div>

        <details className="sw-panel">
          <summary className="p-4 text-sm font-semibold">{t('功能地图与设置入口', 'Feature map and settings')}</summary>
          <p className="px-4 text-sm text-[var(--sw-muted)]">{t('选择图中模块，查看使用说明和页面入口。', 'Select a module to see how to use it and open its page.')}</p>

          <div className="p-4 space-y-4">
            <div className="border border-[var(--sw-line)] bg-[#060608] overflow-x-auto">
              <svg viewBox="0 0 966 252" className="w-full min-w-[760px] h-auto select-none">
                <defs>
                  <pattern id="guide-grid" width="24" height="24" patternUnits="userSpaceOnUse">
                    <path d="M 24 0 L 0 0 0 24" fill="none" stroke="#15151b" strokeWidth="1" />
                  </pattern>
                  <marker id="g-arr" viewBox="0 0 10 10" refX="8" refY="5" markerWidth="5" markerHeight="5" orient="auto-start-reverse">
                    <path d="M 0 1.5 L 10 5 L 0 8.5 z" fill="#71717a" />
                  </marker>
                  <marker id="g-arr-hi" viewBox="0 0 10 10" refX="8" refY="5" markerWidth="5" markerHeight="5" orient="auto-start-reverse">
                    <path d="M 0 1.5 L 10 5 L 0 8.5 z" fill="#ff4d00" />
                  </marker>
                </defs>
                <rect width="966" height="252" fill="url(#guide-grid)" />

                {/* Tier Column Headers */}
                <text x="126" y="28" textAnchor="middle" fill="#71717a" className="text-[10px] font-mono">TIER 1 // GIT &amp; SECURITY</text>
                <text x="364" y="28" textAnchor="middle" fill="#ff4d00" className="text-[10px] font-mono">{t('任务与监控', 'Jobs & monitoring')}</text>
                <text x="602" y="28" textAnchor="middle" fill="#38bdf8" className="text-[10px] font-mono">TIER 3 // AI &amp; MEMORY</text>
                <text x="840" y="28" textAnchor="middle" fill="#22c55e" className="text-[10px] font-mono">{t('发布与测试', 'Deploy & test')}</text>

                {/* Connecting Signal Lines */}
                {archLinks.map(([from, to, color], idx) => {
                  const a = nodePos(from);
                  const b = nodePos(to);
                  const active = from === selectedArch || to === selectedArch;
                  let d = '';
                  if (from === 'ctrl' && to === 'k8s-cd') {
                    // Route cleanly above top row so it never cuts through Tier 3
                    d = `M ${a.x + boxW / 2} ${a.y} L ${a.x + boxW / 2} 39 L ${b.x + boxW / 2} 39 L ${b.x + boxW / 2} ${b.y - 3}`;
                  } else if (from === 'k8s-cd' && to === 'slo') {
                    // Route cleanly along bottom bus back to SLO Watchdog
                    d = `M ${a.x + boxW / 2} ${a.y + boxH} L ${a.x + boxW / 2} 136 L 720 136 L 720 236 L ${b.x + boxW / 2} 236 L ${b.x + boxW / 2} ${b.y + boxH + 3}`;
                  } else {
                    const sx = a.x + boxW;
                    const sy = a.y + boxH / 2;
                    const tx = b.x - 3;
                    const ty = b.y + boxH / 2;
                    const mx = (sx + tx) / 2;
                    d = `M ${sx} ${sy} C ${mx} ${sy}, ${mx} ${ty}, ${tx} ${ty}`;
                  }
                  return (
                    <path
                      key={idx}
                      d={d}
                      fill="none"
                      stroke={active ? '#ff4d00' : color}
                      strokeWidth={active ? '2' : '1.2'}
                      strokeOpacity={active ? '0.95' : '0.35'}
                      markerEnd={active ? 'url(#g-arr-hi)' : 'url(#g-arr)'}
                    />
                  );
                })}

                {/* Clickable Hardware Nodes */}
                {ARCH_NODES.map((n) => {
                  const x = colX[n.col];
                  const y = rowY[n.row];
                  const isSel = selectedArch === n.id;
                  const stroke = isSel ? '#ff4d00' : n.accent ? '#52525b' : '#2e2e36';
                  return (
                    <g
                      key={n.id}
                      transform={`translate(${x}, ${y})`}
                      role="button" tabIndex={0} aria-pressed={isSel} aria-label={lang === 'zh' ? n.zhTitle : n.enTitle}
                      onKeyDown={e => { if (e.key === 'Enter' || e.key === ' ') { e.preventDefault(); setSelectedArch(n.id); } }}
                      onClick={() => setSelectedArch(n.id)}
                      className="cursor-pointer"
                    >
                      <rect width={boxW} height={boxH} rx="2" fill={isSel ? '#181412' : '#0f0f13'} stroke={stroke} strokeWidth={isSel ? '2' : '1'} />
                      <rect x="0" y="0" width="3" height={boxH} fill={isSel || n.accent ? '#ff4d00' : '#52525b'} />
                      <rect x="10" y="9" width="36" height="14" rx="1" fill={isSel ? '#ff4d00' : '#27272a'} />
                      <text x="28" y="19" textAnchor="middle" fill={isSel ? '#09090b' : '#d4d4d8'} className="text-[8.5px] font-mono font-bold">
                        {n.code}
                      </text>
                      <text x="10" y="40" fill="#f4f4f5" className="text-[11.5px] font-sans font-semibold">
                        {lang === 'en' ? n.enTitle : n.zhTitle}
                      </text>
                      <text x="10" y="56" fill="#71717a" className="text-[9.5px] font-mono">
                        {n.sub}
                      </text>
                    </g>
                  );
                })}
              </svg>
            </div>

            {/* Selected Node Live Inspector */}
            <div className="sw-recess p-4 flex flex-wrap items-center justify-between gap-4">
              <div className="space-y-1 max-w-3xl">
                <div className="flex flex-wrap items-center gap-2 font-mono text-xs">
                  <span className="bg-[#ff4d00] text-[#09090b] px-1.5 py-0.5 text-[10px] font-bold">{archInfo.code}</span>
                  <span className="font-semibold text-[var(--sw-ink)]">{lang === 'en' ? archInfo.enTitle : archInfo.zhTitle}</span>
                  <span className="text-[10px] text-[var(--sw-muted)]">· {archInfo.protocol}</span>
                </div>
                <p className="text-xs text-[var(--sw-ink)] leading-relaxed">
                  {lang === 'en' ? archInfo.enDesc : archInfo.zhDesc}
                </p>
              </div>
              <Link href={archInfo.href} className="sw-btn-signal px-3.5 py-2 shrink-0">
                {lang === 'en' ? archInfo.enCta : archInfo.zhCta} <ArrowUpRight className="h-3.5 w-3.5" />
              </Link>
            </div>
          </div>
        </details>

        <details className="sw-panel">
          <summary className="p-4 text-sm font-semibold">{t('默认角色与仓库权限', 'Default roles and repository permissions')}</summary>
          <div className="px-4 pb-3 flex flex-wrap gap-2 justify-between text-sm">
            <p>{t('表格显示各角色的默认权限。实际操作前请核对该仓库的成员授权。', 'These are role defaults. Check the member’s repository permissions before acting.')}</p>
            <Link href="/settings#rbac" className="underline">{t('成员与权限', 'Permissions')}</Link>
          </div>
          <div className="relative overflow-x-auto">
            <table className="w-full text-left font-mono text-xs whitespace-nowrap border-collapse">
              <thead>
                <tr className="border-b border-[var(--sw-line)] bg-[var(--sw-recess)]/60 text-[10px] text-[var(--sw-muted)]">
                  <th className="px-3.5 py-2.5" scope="col">{t('角色', 'Role')}</th>
                  <th className="px-2.5 py-2.5 text-center" scope="col">{t('审查', 'Review')}</th>
                  <th className="px-2.5 py-2.5 text-center" scope="col">{t('合并', 'Merge')}</th>
                  <th className="px-2.5 py-2.5 text-center" scope="col">{t('预发', 'Staging')}</th>
                  <th className="px-2.5 py-2.5 text-center" scope="col">{t('生产', 'Prod')}</th>
                  <th className="px-2.5 py-2.5 text-center" scope="col">{t('回滚', 'Rollback')}</th>
                  <th className="px-2.5 py-2.5 text-center" scope="col">{t('策略', 'Policy')}</th>
                </tr>
              </thead>
              <tbody className="divide-y divide-[var(--sw-line)]">
                {RBAC_MATRIX.map((r) => (
                  <tr key={r.role} className="hover:bg-[var(--sw-recess)]/50">
                    <td className="px-3.5 py-2.5">
                      <div className="font-semibold text-[var(--sw-ink)]">{r.role}</div>
                      <div className="text-[10px] text-[var(--sw-muted)] font-sans">{lang === 'en' ? r.en : r.zh}</div>
                    </td>
                    {r.perms.map((ok, i) => (
                      <td key={i} className="px-2.5 py-2.5 text-center">
                        {ok ? (
                          <span className="inline-block border border-emerald-500/40 bg-emerald-500/10 text-emerald-500 px-1.5 py-0.5 text-[10px] font-bold">
                            <span aria-hidden="true">✓</span><span className="sr-only">{t('允许', 'Allowed')}</span>
                          </span>
                        ) : (
                          <span className="text-[var(--sw-muted)]"><span aria-hidden="true">—</span><span className="sr-only">{t('未授予', 'Not granted')}</span></span>
                        )}
                      </td>
                    ))}
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        </details>
      </div>
    </AppShell>
  );
}
