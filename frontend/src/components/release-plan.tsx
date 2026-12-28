'use client';

import { fmtTime } from '@/lib/api';
import { useI18n, type Lang } from '@/lib/i18n';

function action(rel:any, lang:Lang) {
  const plan=rel.decision?.plan;
  if(plan?.kind==='canary')return lang==='en'?`Canary · ${plan.weight_pct}%`:`灰度分流 ${plan.weight_pct}%`;
  if(plan?.kind==='promotion')return lang==='en'?'Promote · 100%':'全量晋升 100%';
  return lang==='en'?'Deploy':'发布';
}

export function confirmApproval(rel:any,lang:Lang) {
  const plan=rel.decision?.plan;
  if(!plan)return false;
  const prompt=lang==='en'?'Approve this release?':'确认批准本次发布？';
  return window.confirm([prompt,`${rel.project_path} · ${rel.environment} · ${action(rel,lang)}`,
    `Rev #${rel.revision} · ${rel.commit_sha}`, plan.image,
    `${plan.port} · ${plan.probe}`].join('\n'));
}

export function ReleasePlan({rel}:{rel:any}) {
  const {t,lang}=useI18n();
  const d=rel.decision??{};
  const plan=d.plan;
  if(!plan)return <p role="alert">{t('缺少审批清单，请重新申请。','No approval snapshot. Submit a new request.')}</p>;
  return <div className="mt-3 space-y-1.5 text-xs leading-5 text-[var(--sw-muted)] break-words min-w-0">
    <div className="flex items-baseline flex-wrap gap-x-3 gap-y-1">
      <strong className="text-sm text-[var(--sw-ink)]">{action(rel,lang)} · REV#{rel.revision}</strong>
      <span>{fmtTime(rel.created_at,lang)} · {d.requested_by}</span>
      <span>{t('基线','Baseline')} {rel.previous_revision?`#${rel.previous_revision}`:'—'}</span>
      <span>{t('申请时 CI','CI at submission')} {d.ci_status || '—'} {d.pipeline_id?`#${d.pipeline_id}`:''}</span>
    </div>
    <div className="font-mono break-all">{rel.git_ref} · {rel.commit_sha}</div>
    <div className="rounded bg-[var(--sw-recess)] p-2 font-mono break-all">
      <p>{plan.image}</p>
      <p>{t('端口','Port')} {plan.port} · GET {plan.probe}</p>
    </div>
    {!d.diff_known && <p className="font-medium text-amber-700 dark:text-amber-400">
      {t('差异未完整覆盖，批准前请核对提交。','Diff incomplete. Inspect the commit before approval.')}
      {d.coverage?.total > 0 && ` ${d.coverage.included}/${d.coverage.total}`}
    </p>}
    {Array.isArray(d.reasons)&&d.reasons.length>0 && <ul className="list-disc pl-4 space-y-0.5">
      {d.reasons.map((reason:string,i:number)=><li key={i}>{reason}</li>)}
    </ul>}
  </div>;
}
