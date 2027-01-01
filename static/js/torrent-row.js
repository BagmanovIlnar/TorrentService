import { css, fmtSize, fmtSpeed, fmtEta, fmtDuration, fmtDate, statusLabel, statusClass, esc } from './util.js';

export const hostOf = (u) => u.split('://')[1]?.split(/[/:]/)[0] || u;
const now = () => Math.floor(Date.now() / 1000);

// Описание колонок: get — ключ сортировки, html — ячейка. Порядок = порядок в таблице.
export const COLS = {
  name: { label: 'Имя', get: (t) => t.name.toLowerCase(), html: (t) => {
    const sub = [t.category ? `<span class="cat">${esc(t.category)}</span>` : '', t.error ? `<span class="error">${esc(t.error)}</span>` : '', t.shared ? '👥 общий' : '', t.mine === false ? `👤 ${esc(t.subscribers[0] || '')}` : ''].filter(Boolean).join(' · ');
    return `<div class="name" title="${esc(t.name)}">${esc(t.name)}${sub ? `<br><span class="sub">${sub}</span>` : ''}</div>`;
  } },
  size: { label: 'Размер', num: true, get: (t) => t.size, html: (t) => fmtSize(t.size) },
  progress: { label: 'Прогресс', num: true, get: (t) => t.progress, html: (t) =>
    `<span class="bar ${t.progress >= 1 ? 'done' : ''}"><div style="width:${(t.progress * 100).toFixed(1)}%"></div></span>${(t.progress * 100).toFixed(1)}%` },
  status: { label: 'Состояние', get: (t) => statusLabel(t), html: (t) =>
    `<span class="chip ${statusClass(t)}">${statusLabel(t)}${t.forced ? ' ⚡' : ''}${t.user_paused ? ' (вы)' : ''}</span>` },
  seeds: { label: 'Раздают', num: true, get: (t) => t.seeders, html: (t) => t.seeders },
  peers: { label: 'Качают', num: true, get: (t) => t.peers, html: (t) => t.peers },
  down: { label: '↓ скор.', num: true, get: (t) => t.down_speed, html: (t) => fmtSpeed(t.down_speed) },
  up: { label: '↑ скор.', num: true, get: (t) => t.up_speed, html: (t) => fmtSpeed(t.up_speed) },
  eta: { label: 'ETA', num: true, get: (t) => (t.progress >= 1 ? 1e15 : t.eta_sec || 1e14), html: (t) => fmtEta(t.eta_sec) },
  ratio: { label: 'Ратио', num: true, get: (t) => t.ratio, html: (t) => t.ratio.toFixed(2) },
  downloaded: { label: 'Скачано', num: true, get: (t) => t.downloaded, html: (t) => fmtSize(t.downloaded) },
  uploaded: { label: 'Отдано', num: true, get: (t) => t.uploaded, html: (t) => fmtSize(t.uploaded) },
  time: { label: 'Время', num: true, get: (t) => now() - t.added_at, html: (t) => fmtDuration(now() - t.added_at) },
  seeding_time: { label: 'Время раздачи', num: true, get: (t) => (t.completed_at ? now() - t.completed_at : -1), html: (t) => (t.completed_at ? fmtDuration(now() - t.completed_at) : '—') },
  added: { label: 'Добавлен', num: true, get: (t) => t.added_at, html: (t) => fmtDate(t.added_at) },
  completed: { label: 'Завершён', num: true, get: (t) => t.completed_at || 0, html: (t) => (t.completed_at ? fmtDate(t.completed_at) : '—') },
  priority: { label: 'Очередь', num: true, get: (t) => t.priority, html: (t) => t.priority },
  category: { label: 'Категория', get: (t) => t.category || '', html: (t) => esc(t.category || '') },
  tags: { label: 'Теги', get: (t) => t.tags.join(', '), html: (t) => t.tags.map((x) => `<span class="chip tag">${esc(x)}</span>`).join(' ') },
  tracker: { label: 'Трекер', get: (t) => hostOf(t.tracker), html: (t) => `<span class="muted">${esc(hostOf(t.tracker))}</span>` },
  subscribers: { label: 'Подписчики', get: (t) => t.subscribers.join(','), html: (t) => `<span class="muted">${esc(t.subscribers.join(', '))}</span>` },
};
export const DEFAULT_COLS = ['name', 'size', 'progress', 'status', 'seeds', 'peers', 'down', 'up', 'eta', 'ratio', 'added', 'category', 'tags'];

const tpl = document.createElement('template');
tpl.innerHTML = `
<style>
  ${css}
  :host { display: table-row; cursor: default; }
  :host(.selected) td { background: #232135; }
  :host(.current) td { background: #2a2a4a; }
  td { padding: 5px 8px; }
  td.num { text-align: right; }
  .name { max-width: 420px; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .sub { color: var(--muted); font-size: 11px; }
  .sub .error { color: var(--err); }
  .chip.tag { background: var(--panel2); color: var(--muted); border: 1px solid var(--border); }
  .actions { white-space: nowrap; text-align: right; }
  .actions button { padding: 0 7px; height: 24px; margin-left: 3px; }
  @media (max-width: 820px) { .name { max-width: 240px; } }
  .actions button.danger:hover { color: var(--err); border-color: var(--err); }
</style>
<td class="chk"><input type="checkbox"></td>`;

class TorrentRow extends HTMLElement {
  constructor() {
    super();
    this.attachShadow({ mode: 'open' }).appendChild(tpl.content.cloneNode(true));
    this.cols = [];
  }

  set cols(c) {
    if (c.join() === this.cols.join()) return;
    this._cols = c;
    this.render();
  }
  get cols() { return this._cols || []; }

  set data(t) {
    this._t = t;
    this.render();
  }
  get data() { return this._t; }

  set selected(v) { this.classList.toggle('selected', !!v); this.shadowRoot.querySelector('.chk input').checked = !!v; }
  set current(v) { this.classList.toggle('current', !!v); }

  render() {
    const t = this._t;
    if (!t) return;
    const root = this.shadowRoot;
    root.querySelectorAll('td:not(.chk)').forEach((td) => td.remove());
    const chk = root.querySelector('.chk input');
    chk.onchange = () => document.dispatchEvent(new CustomEvent('row-check', { detail: { hash: t.hash, on: chk.checked } }));
    const frag = document.createDocumentFragment();
    for (const key of this.cols) {
      const c = COLS[key];
      const td = document.createElement('td');
      if (c.num) td.className = 'num';
      td.innerHTML = c.html(t);
      frag.appendChild(td);
    }
    const act = document.createElement('td');
    act.className = 'actions';
    // чужой торрент (админ смотрит) — без кнопок, только наблюдение
    if (t.mine !== false) {
      const paused = t.user_paused || t.seeding_paused || t.status === 'paused' || t.status === 'queued';
      const b1 = Object.assign(document.createElement('button'), { textContent: paused ? '▶' : '⏸', title: paused ? 'Старт' : 'Стоп' });
      b1.onclick = (e) => { e.stopPropagation(); document.dispatchEvent(new CustomEvent('row-action', { detail: { action: paused ? 'resume' : 'pause', hash: t.hash } })); };
      const b2 = Object.assign(document.createElement('button'), { textContent: '✕', className: 'danger', title: 'Удалить' });
      b2.onclick = (e) => { e.stopPropagation(); document.dispatchEvent(new CustomEvent('row-action', { detail: { action: 'delete', hash: t.hash } })); };
      act.append(b1, b2);
    }
    frag.appendChild(act);
    root.appendChild(frag);
  }
}
customElements.define('torrent-row', TorrentRow);
