'use client';

import { useEffect, useState } from 'react';
import { useQueryClient } from '@tanstack/react-query';
import { api, statusLabel } from './api';
import { useI18n } from './i18n';

type Notice = { type: 'ok' | 'err'; text: string };
type Pending = { id: string; target: string };

// Background endpoints return a receipt. Refresh affected views on completion,
// and keep the matching control disabled while the job owns that resource.
export function useJobTracker(notify: (notice: Notice) => void) {
  const [jobs, setJobs] = useState<Pending[]>([]);
  const qc = useQueryClient();
  const { lang } = useI18n();

  function track(receipt: { job_id?: string } | undefined, target: string) {
    const id = receipt?.job_id;
    if (id) setJobs(list => list.some(job => job.id === id) ? list : [...list, { id, target }]);
  }

  useEffect(() => {
    if (!jobs.length) return;
    let stopped = false;
    let misses = 0;
    let timer = window.setTimeout(poll, 1200);
    async function poll() {
      const results = await Promise.allSettled(jobs.map(job => api.job(job.id)));
      if (stopped) return;
      const completed = new Set<string>();
      const errors: string[] = [];
      let skipped = false;
      for (const [i, result] of results.entries()) {
        if (result.status === 'rejected') { skipped = true; continue; }
        const job = result.value;
        if (!['failed', 'uncertain', 'succeeded'].includes(job.state)) continue;
        completed.add(jobs[i].id);
        if (job.state !== 'succeeded') {
          errors.push(job.id + ' · ' + (job.error || statusLabel(job.state, lang)));
        } else if (job.result?.agent?.recheck && job.result.agent.recheck !== 'completed') {
          errors.push(lang==='zh' ? '修复已推送，复审尚未完成。请核对新提交。' : 'The fix was pushed. Check the new commit and rerun the incomplete review.');
        } else if(job.result?.agent?.comment==='failed'){
          errors.push(lang==='zh' ? '修复已推送，评论送达待核对。' : 'The fix was pushed. Verify comment delivery.');
        }
      }
      if (completed.size) {
        setJobs(list => list.filter(job => !completed.has(job.id)));
        for (const resource of ['overview', 'reviews', 'heals', 'delivery-detail', 'repo-mrs', 'repo-pipelines', 'repos', 'memory-stats', 'releases']) {
          qc.invalidateQueries({ queryKey: [resource] });
        }
        notify(errors.length ? { type: 'err', text: errors.join(' · ') } : {
          type: 'ok', text: lang === 'zh' ? '后台任务已完成，已刷新结果。' : 'Background task complete. Results refreshed.',
        });
        return;
      }
      misses = skipped ? misses + 1 : 0;
      if (misses === 3) notify({ type: 'err', text: lang === 'zh'
        ? '暂时无法获取任务状态，正在重试。请勿重复提交。'
        : 'Task status unavailable. Retrying. Avoid duplicate submissions.' });
      timer = window.setTimeout(poll, misses > 2 ? 10000 : 3000);
    }
    return () => { stopped = true; window.clearTimeout(timer); };
  }, [jobs, qc, lang, notify]);

  return { track, pending: (target: string) => jobs.some(job => job.target === target) };
}
