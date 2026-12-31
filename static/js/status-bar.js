import { api } from './api.js';
import { css, fmtSize, fmtSpeed } from './util.js';

const tpl = document.createElement('template');
tpl.innerHTML = `
<style>
  ${css}
  :host { display: flex; align-items: center; gap: 14px; padding: 5px 12px; background: var(--panel); border-top: 1px solid var(--border); font-size: 12px; color: var(--muted); flex-wrap: wrap; }
  :host([hidden]) { display: none; }
  #conn { font-size: 11px; }
  #conn.ok { color: var(--ok); }
  #conn.bad { color: var(--err); }
  b { color: var(--text); font-weight: 500; font-variant-numeric: tabular-nums; }
  #alt { padding: 0 8px; height: 24px; }
  @media (max-width: 820px) { :host { gap: 10px; padding: 6px 10px; } #free, #dht { display: none; } }
  #alt.on { border-color: var(--warn); color: var(--warn); }
  .grow { flex: 1; }
</style>
<span id="conn" class="bad" title="Состояние связи">●</span>
<span id="dht">DHT: —</span>
<span id="free">свободно: —</span>
<button id="alt" title="Альтернативные лимиты скорости («черепаха»)">🐢</button>
<span>↓ <b id="ds">0</b> <span id="dt"></span></span>
<span>↑ <b id="us">0</b> <span id="ut"></span></span>
<span class="grow"></span>
<span id="count"></span>`;

class StatusBar extends HTMLElement {
  constructor() {
    super();
    this.attachShadow({ mode: 'open' }).appendChild(tpl.content.cloneNode(true));
    const $ = (s) => this.shadowRoot.querySelector(s);
    this.$ = $;
    document.addEventListener('torrents-updated', (e) => { $('#count').textContent = `${e.detail.list.length} торрентов`; });
    document.addEventListener('auth-ok', () => api.me().then((me) => { this.admin = me.role === 'admin'; }).catch(() => {}));
    $('#alt').onclick = async () => {
      if (!this.admin) { alert('Только админ'); return; }
      try { await api.setAlt(!this.alt); this.refresh(); } catch (ex) { alert(ex.message); }
    };
  }
  start() { this.stop(); this.refresh(); this.timer = setInterval(() => this.refresh(), 2000); }
  stop() { clearInterval(this.timer); this.timer = null; }

  async refresh() {
    let d;
    try { d = await api.transfer(); } catch { return; }
    this.alt = d.use_alt_speed_limits;
    const $ = this.$;
    const conn = $('#conn');
    conn.className = d.connection_status === 'connected' ? 'ok' : 'bad';
    conn.title = `Состояние связи: ${d.connection_status === 'connected' ? 'подключено' : 'нет соединений'}`;
    $('#dht').textContent = `DHT: ${d.dht_nodes}`;
    $('#free').textContent = `свободно: ${fmtSize(d.free_space_on_disk)}`;
    $('#ds').textContent = fmtSpeed(d.dl_info_speed);
    $('#us').textContent = fmtSpeed(d.up_info_speed);
    $('#dt').textContent = `(${fmtSize(d.dl_info_data)} / всего ${fmtSize(d.alltime_dl)})`;
    $('#ut').textContent = `(${fmtSize(d.up_info_data)} / всего ${fmtSize(d.alltime_ul)})`;
    const lim = (v) => (v ? ` лимит ${fmtSpeed(v)}` : '');
    $('#ds').title = lim(d.dl_rate_limit);
    $('#us').title = lim(d.up_rate_limit);
    $('#alt').classList.toggle('on', d.use_alt_speed_limits);
    $('#alt').title = `Альтернативные лимиты скорости: ${d.use_alt_speed_limits ? 'вкл.' : 'выкл.'}`;
  }
}
customElements.define('status-bar', StatusBar);
