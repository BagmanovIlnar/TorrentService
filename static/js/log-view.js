import { api } from './api.js';
import { css, esc } from './util.js';

const tpl = document.createElement('template');
tpl.innerHTML = `
<style>
  ${css}
  :host { display: block; padding: 12px; }
  .toolbar { display: flex; gap: 14px; margin-bottom: 8px; align-items: center; color: var(--muted); }
  .toolbar label { display: flex; gap: 4px; align-items: center; }
  .log { font: 12px/1.5 ui-monospace, Menlo, monospace; background: var(--panel); border: 1px solid var(--border); border-radius: var(--radius); padding: 8px 10px; overflow: auto; height: calc(100vh - 160px); height: calc(100dvh - 160px); }
  @media (max-width: 820px) { .log { height: calc(100dvh - 250px); } .toolbar { flex-wrap: wrap; gap: 8px; } }
  .log div { white-space: pre-wrap; word-break: break-all; }
  .log .WARN { color: var(--warn); }
  .log .ERROR { color: var(--err); }
  .log .DEBUG { color: var(--muted); }
</style>
<div class="toolbar">
  <label><input type="checkbox" id="info" checked> обычные</label>
  <label><input type="checkbox" id="warn" checked> предупреждения</label>
  <label><input type="checkbox" id="err" checked> ошибки</label>
  <span class="grow"></span>
  <button id="clear">Очистить</button>
</div>
<div class="log" id="log"></div>`;

class LogView extends HTMLElement {
  constructor() {
    super();
    this.attachShadow({ mode: 'open' }).appendChild(tpl.content.cloneNode(true));
    this.entries = [];
    this.lastId = 0;
    const $ = (s) => this.shadowRoot.querySelector(s);
    for (const id of ['info', 'warn', 'err']) $(`#${id}`).onchange = () => this.render();
    $('#clear').onclick = () => { this.entries = []; this.render(); };
  }
  start() { this.stop(); this.refresh(); this.timer = setInterval(() => this.refresh(), 3000); }
  stop() { clearInterval(this.timer); this.timer = null; }

  async refresh() {
    try {
      const fresh = await api.log(this.lastId);
      if (fresh.length) { this.lastId = fresh[fresh.length - 1].id; this.entries.push(...fresh); this.render(); }
    } catch { /* 401 */ }
  }

  render() {
    const $ = (s) => this.shadowRoot.querySelector(s);
    const show = { INFO: $('#info').checked, WARN: $('#warn').checked, ERROR: $('#err').checked, DEBUG: $('#info').checked, TRACE: $('#info').checked };
    const log = $('#log');
    const atBottom = log.scrollTop + log.clientHeight >= log.scrollHeight - 20;
    log.innerHTML = this.entries.filter((e) => show[e.level]).map((e) => `<div class="${e.level}">${esc(e.line)}</div>`).join('');
    if (atBottom) log.scrollTop = log.scrollHeight;
  }
}
customElements.define('log-view', LogView);
