// Общие утилиты и общий CSS для веб-компонентов (интерполируется в <style> шаблонов).

export const fmtSize = (b) => {
  if (!b) return '0 B';
  const u = ['B', 'KB', 'MB', 'GB', 'TB', 'PB'];
  let i = 0, v = b;
  while (v >= 1024 && i < u.length - 1) { v /= 1024; i++; }
  return `${v < 10 ? v.toFixed(1) : Math.round(v)} ${u[i]}`;
};

export const fmtSpeed = (bps) => (bps ? `${fmtSize(bps)}/с` : '0');

export const fmtEta = (sec) => {
  if (!sec || sec >= 8640000) return '∞';
  sec = Math.floor(sec);
  const d = Math.floor(sec / 86400), h = Math.floor((sec % 86400) / 3600), m = Math.floor((sec % 3600) / 60), s = sec % 60;
  if (d) return `${d}д ${h}ч`;
  if (h) return `${h}ч ${m}м`;
  if (m) return `${m}м ${s}с`;
  return `${s}с`;
};

export const fmtDuration = (sec) => {
  if (!sec) return '0с';
  return fmtEta(sec).replace('∞', '');
};

export const esc = (s) => String(s ?? '').replace(/[&<>"']/g, (c) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' }[c]));

export const fmtDate = (ts) => (ts > 0 ? new Date(ts * 1000).toLocaleString() : '—');
export const fmtDay = (ts) => (ts > 0 ? new Date(ts * 1000).toLocaleDateString() : '—');

export const copyText = async (text) => {
  try { await navigator.clipboard.writeText(text); } catch {
    const ta = document.createElement('textarea');
    ta.value = text; document.body.appendChild(ta); ta.select();
    document.execCommand('copy'); ta.remove();
  }
};

export const download = (blob, filename) => {
  const a = document.createElement('a');
  a.href = URL.createObjectURL(blob);
  a.download = filename;
  a.click();
  setTimeout(() => URL.revokeObjectURL(a.href), 5000);
};

export const el = (tag, attrs = {}, ...children) => {
  const e = document.createElement(tag);
  for (const [k, v] of Object.entries(attrs)) {
    if (k === 'class') e.className = v;
    else if (k === 'style') e.style.cssText = v;
    else if (k.startsWith('on')) e.addEventListener(k.slice(2), v);
    else if (v !== null && v !== undefined) e.setAttribute(k, v);
  }
  for (const c of children) if (c !== null && c !== undefined) e.append(c);
  return e;
};

// Общие стили: подмешиваются в <style> каждого компонента (переменные — из :root в index.html)
export const css = `
  * { box-sizing: border-box; }
  * { scrollbar-width: thin; scrollbar-color: var(--border2) transparent; } /* Firefox + новые Chrome/Safari */
  ::-webkit-scrollbar { width: 10px; height: 10px; }
  ::-webkit-scrollbar-thumb { background: var(--border2); border-radius: 5px; }
  ::-webkit-scrollbar-track, ::-webkit-scrollbar-corner { background: transparent; } /* старые Safari: белая дорожка */
  :host { font: 14px/1.5 system-ui, -apple-system, sans-serif; color: var(--text); }
  h2 { font-size: 12px; text-transform: uppercase; letter-spacing: .6px; color: var(--muted); margin: 0 0 8px; }
  h3 { font-size: 12px; color: var(--muted); margin: 14px 0 6px; font-weight: 500; text-transform: uppercase; letter-spacing: .4px; }
  table { width: 100%; border-collapse: collapse; }
  th { text-align: left; font-size: 12px; color: var(--muted); font-weight: 500; padding: 6px 8px; border-bottom: 1px solid var(--border); white-space: nowrap; user-select: none; }
  td { padding: 6px 8px; border-bottom: 1px solid var(--border); vertical-align: middle; }
  tr:hover td { background: rgba(255,255,255,.03); }
  .num { font-variant-numeric: tabular-nums; white-space: nowrap; }
  .muted { color: var(--muted); }
  .mono { font-family: ui-monospace, Menlo, monospace; font-size: 12.5px; word-break: break-all; }
  a { color: var(--accent); }
  input, select, textarea, button { font: inherit; color: inherit; }
  input[type=text], input[type=search], input[type=number], input[type=password], select, textarea {
    background: var(--panel2); color: var(--text); border: 1px solid var(--border2);
    border-radius: var(--radius); padding: 0 10px; outline: none; min-width: 0;
  }
  input[type=text], input[type=search], input[type=number], input[type=password], select { height: var(--ctl); }
  textarea { padding: 8px 10px; }
  input:focus, select:focus, textarea:focus { border-color: var(--accent); }
  input[type=checkbox] { accent-color: var(--accent); width: 14px; height: 14px; margin: 0; vertical-align: middle; cursor: pointer; }
  /* кнопки как в hls-dl: обычная — «ghost», главная — «act» */
  button, .btn {
    background: transparent; color: #ccc; border: 1px solid #666;
    border-radius: var(--radius); padding: 0 12px; cursor: pointer; white-space: nowrap; line-height: 1.3; height: var(--ctl);
  }
  button:hover, .btn:hover { border-color: #999; color: #fff; }
  button:disabled { opacity: .5; cursor: default; }
  button.primary { background: var(--accent); color: #fff; border-color: var(--accent); }
  button.primary:hover { background: var(--accent-h); border-color: var(--accent-h); }
  button.danger { color: var(--err); border-color: var(--err); }
  button.link { background: none; border: 0; color: var(--accent); padding: 0; cursor: pointer; height: auto; }
  button.icon { padding: 0 7px; height: 26px; }
  .row { display: flex; gap: 8px; align-items: center; flex-wrap: wrap; }
  .grow { flex: 1; min-width: 0; }
  .chip { font-size: 11px; padding: 1px 7px; border-radius: 9px; white-space: nowrap; }
  .chip.downloading { background: rgba(123,108,255,.15); color: var(--accent); }
  .chip.seeding { background: rgba(63,185,80,.15); color: var(--ok); }
  .chip.paused { background: rgba(210,153,34,.15); color: var(--warn); }
  .chip.queued { background: rgba(136,136,136,.15); color: var(--muted); }
  .chip.checking { background: rgba(111,208,208,.15); color: #6fd0d0; }
  .chip.error { background: rgba(255,123,114,.15); color: var(--err); }
  .chip.limit { background: rgba(180,140,255,.15); color: #b48cff; }
  .empty { color: var(--muted); padding: 24px; text-align: center; }
  .bar { width: 120px; height: 8px; background: var(--panel2); border-radius: 4px; overflow: hidden; display: inline-block; vertical-align: middle; margin-right: 6px; }
  .bar > div { height: 100%; background: var(--accent); }
  .bar.done > div { background: var(--ok); }
  details > summary { cursor: pointer; color: var(--muted); font-size: 12px; user-select: none; }
  .warn { color: var(--warn); }
  .err { color: var(--err); font-size: 12px; }
  .ok { color: var(--ok); }
`;

// Русские подписи состояний (статус librqbit + скорость -> как в qBittorrent)
export const statusLabel = (t) => {
  if (t.seeding_paused) {
    return { ratio: 'лимит ратио', time: 'лимит времени', inactive: 'нет активности' }[t.seeding_paused] || 'лимит';
  }
  const fin = t.progress >= 1 || t.status === 'seeding';
  switch (t.status) {
    case 'downloading': return t.down_speed > 0 ? 'скачивается' : 'простой';
    case 'seeding': return t.up_speed > 0 ? 'раздаётся' : 'простой';
    case 'paused': return fin ? 'остановлен' : 'на паузе';
    case 'queued': return 'в очереди';
    case 'checking': return 'проверка';
    case 'error': return 'ошибка';
    default: return t.status;
  }
};

export const statusClass = (t) => {
  if (t.seeding_paused) return 'limit';
  if (t.status === 'downloading' && t.down_speed === 0) return 'downloading';
  if (t.status === 'seeding' && t.up_speed === 0) return 'seeding';
  return t.status;
};

import { formDialog } from './ctxmenu.js';

/// Диалог лимитов раздачи (общий для торрента и категории). null = сброс.
export async function limitsDialog(lim = {}) {
  const v = await formDialog('Лимиты раздачи', [
    { type: 'heading', label: '0 = без лимита. Срабатывание: пауза либо удаление с файлами (для всех подписчиков).' },
    { name: 'ratio', label: 'Ратио', type: 'number', value: lim.ratio ?? 0, step: '0.05', min: 0 },
    { name: 'minutes', label: 'Сидировать не дольше, мин', type: 'number', value: lim.minutes ?? 0, min: 0 },
    { name: 'inactive_minutes', label: 'Без исходящего трафика, мин', type: 'number', value: lim.inactive_minutes ?? 0, min: 0 },
    { name: 'action', label: 'Действие', type: 'select', value: lim.action ?? 'stop', options: [['stop', 'Пауза'], ['remove', 'Удалить с файлами']] },
  ]);
  if (v === null) return undefined;
  if (!v.ratio && !v.minutes && !v.inactive_minutes) return null;
  return { ratio: v.ratio || 0, minutes: v.minutes || 0, inactive_minutes: v.inactive_minutes || 0, action: v.action };
}
