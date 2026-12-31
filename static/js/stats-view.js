import { api } from './api.js';
import { css, fmtSize, fmtSpeed, fmtDuration } from './util.js';

const tpl = document.createElement('template');
tpl.innerHTML = `
<style>
  ${css}
  :host { display: block; padding: 12px; overflow: auto; }
  .cards { display: grid; grid-template-columns: repeat(auto-fill, minmax(220px, 1fr)); gap: 10px; }
  .card { background: var(--panel); border: 1px solid var(--border); border-radius: var(--radius); padding: 12px 14px; }
  .card .k { color: var(--muted); font-size: 11px; text-transform: uppercase; letter-spacing: .5px; }
  .card .v { font-size: 18px; margin-top: 4px; font-variant-numeric: tabular-nums; }
  .card .s { color: var(--muted); font-size: 12px; margin-top: 2px; }
  h3 { margin-top: 18px; }
</style>
<h3>Скорость</h3>
<div class="cards" id="speed"></div>
<h3>Объёмы</h3>
<div class="cards" id="vol"></div>
<h3>Торренты</h3>
<div class="cards" id="tor"></div>`;

const card = (k, v, s = '') => `<div class="card"><div class="k">${k}</div><div class="v">${v}</div><div class="s">${s}</div></div>`;

class StatsView extends HTMLElement {
  constructor() {
    super();
    this.attachShadow({ mode: 'open' }).appendChild(tpl.content.cloneNode(true));
  }
  start() { this.stop(); this.refresh(); this.timer = setInterval(() => this.refresh(), 5000); }
  stop() { clearInterval(this.timer); this.timer = null; }

  async refresh() {
    let d;
    try { d = await api.stats(); } catch { return; }
    const $ = (s) => this.shadowRoot.querySelector(s);
    $('#speed').innerHTML = [
      card('↓ загрузка', fmtSpeed(d.dl_speed)), card('↑ отдача', fmtSpeed(d.up_speed)),
      card('Пиров', d.connected_peers), card('DHT-узлы', d.dht_nodes),
    ].join('');
    const ratio = d.alltime_dl ? (d.alltime_ul / d.alltime_dl).toFixed(2) : '—';
    $('#vol').innerHTML = [
      card('Скачано за сессию', fmtSize(d.session_dl)), card('Отдано за сессию', fmtSize(d.session_ul)),
      card('Скачано всего', fmtSize(d.alltime_dl)), card('Отдано всего', fmtSize(d.alltime_ul), `ратио ${ratio}`),
      card('Свободно на диске', fmtSize(d.free_space)), card('Время работы', fmtDuration(d.uptime_seconds)),
    ].join('');
    $('#tor').innerHTML = [
      card('Всего', d.total_torrents, `${d.total_files} файлов, ${fmtSize(d.total_size)}`),
      card('Качаются', d.downloading), card('Раздаются', d.seeding), card('На паузе', d.paused), card('В очереди', d.queued),
    ].join('');
  }
}
customElements.define('stats-view', StatsView);
