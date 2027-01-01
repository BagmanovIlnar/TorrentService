import { api } from './api.js';
import { css, limitsDialog } from './util.js';
import { showMenu, formDialog } from './ctxmenu.js';

// подпись категории в списках: отступ по глубине + последний сегмент («фильмы/новое» → «    новое»)
export const catLabel = (path) => '\u00a0'.repeat(2 * (path.split('/').length - 1)) + path.split('/').pop();

// новая категория диалогом — только название; parent задан — она вложенная в него, иначе корневая (вложенную в корне
// можно и через «/»: «фильмы/новое»). Возвращает путь или null
export async function newCategoryDialog(parent = '') {
  const v = await formDialog(parent ? `Вложенная категория в «${parent}»` : 'Новая категория', [
    { name: 'name', label: 'Название', placeholder: 'Новое', hint: parent ? `появится внутри «${parent}»; файлы торрентов этой категории — в <downloads>/${parent}/<название>/` : 'папка внутри <downloads>; вложенную можно и через «/»: фильмы/новое' },
  ]);
  const name = v?.name.trim().replace(/^\/+|\/+$/g, '');
  if (!name) return null;
  const path = [parent, name].filter(Boolean).join('/');
  await api.addCategory(path);
  return path;
}

const tpl = document.createElement('template');
tpl.innerHTML = `
<style>
  ${css}
  :host { display: block; width: 220px; flex-shrink: 0; border-right: 1px solid var(--border); overflow-y: auto; padding: 16px 10px; background: var(--panel); }
  section { margin-bottom: 14px; }
  summary { font-size: 12px; text-transform: uppercase; letter-spacing: .6px; color: var(--muted); margin-bottom: 6px; }
  ul { list-style: none; margin: 0; padding: 0; }
  li { display: flex; align-items: center; }
  .node {
    flex: 1; padding: 6px 12px; cursor: pointer; border-radius: var(--radius); color: #ccc; border: 0; background: none;
    font: inherit; text-align: left; display: flex; align-items: center; gap: 6px; min-width: 0;
  }
  .node:hover { background: var(--panel2); color: #fff; }
  .node.active { background: var(--accent); color: #fff; }
  .node .name { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .node .cnt { color: var(--muted); font-size: 12px; margin-left: auto; }
  .node.active .cnt { color: #ddd; }
  .node .lim { font-size: 10px; color: var(--warn); }
  .del { background: none; border: 0; color: var(--muted); cursor: pointer; padding: 2px 6px; visibility: hidden; font-size: 14px; }
  li:hover .del { visibility: visible; }
  .del:hover { color: var(--err); }
  .add { display: flex; gap: 4px; margin-top: 6px; }
  .add input { flex: 1; }
  .add button { padding: 0 8px; }
  .del { height: 22px; padding: 0 6px; }
  summary #addcat { float: right; background: none; border: 0; color: var(--muted); cursor: pointer; font-size: 15px; line-height: 1; padding: 0 4px; }
  summary #addcat:hover { color: #fff; }
  /* админ видит категории/теги всех пользователей — создавать и удалять тут нечего */
  :host(.admin) .add, :host(.admin) .del, :host(.admin) #addcat { display: none; }
  /* мобильный: выдвижная панель за ☰ */
  @media (max-width: 820px) {
    :host {
      position: fixed; top: 0; left: 0; bottom: 0; width: min(280px, 84vw); z-index: 500; padding: 12px 8px;
      transform: translateX(-100%); transition: transform .2s; box-shadow: 8px 0 24px rgba(0,0,0,.45);
    }
    :host(.open) { transform: none; }
  }
</style>
<section>
  <details open><summary>Состояние</summary><ul id="status"></ul></details>
</section>
<section>
  <details open><summary>Категории<button id="addcat" title="Добавить категорию">＋</button></summary>
    <ul id="cats" title="Правый клик — действия с торрентами категории, добавить вложенную, удалить"></ul>
  </details>
</section>
<section>
  <details open><summary>Теги</summary>
    <ul id="tags"></ul>
    <div class="add"><input type="text" id="newtag" placeholder="новый тег"><button id="addtag">+</button></div>
  </details>
</section>
<section>
  <details open><summary>Трекеры</summary><ul id="trackers"></ul></details>
</section>`;

const STATUSES = [
  ['all', 'Все'], ['downloading', 'Качаются'], ['seeding', 'Раздаются'], ['completed', 'Завершённые'],
  ['stopped', 'Остановленные'], ['running', 'Активные'], ['stalled', 'Простаивающие'], ['errored', 'Ошибки'],
];

export function statusMatch(t, s) {
  const active = t.status === 'downloading' || t.status === 'seeding';
  switch (s) {
    case 'all': return true;
    case 'downloading': return t.status === 'downloading' || t.status === 'checking';
    case 'seeding': return t.status === 'seeding';
    case 'completed': return t.progress >= 1 || t.status === 'seeding';
    case 'stopped': return t.status === 'paused';
    case 'running': return active && (t.down_speed > 0 || t.up_speed > 0);
    case 'stalled': return active && t.down_speed === 0 && t.up_speed === 0;
    case 'errored': return t.status === 'error';
    default: return true;
  }
}

// плоский список ["movies", "movies/action"] -> дерево
function buildTree(names) {
  const root = { children: new Map() };
  for (const n of names) {
    let node = root;
    for (const part of n.split('/')) {
      if (!node.children.has(part)) node.children.set(part, { children: new Map() });
      node = node.children.get(part);
    }
    node.full = n;
  }
  return root;
}

class Sidebar extends HTMLElement {
  constructor() {
    super();
    this.attachShadow({ mode: 'open' }).appendChild(tpl.content.cloneNode(true));
    this.sel = { status: 'all', category: null, tag: null, tracker: null };
    this.list = [];
    this.cats = [];
    this.tags = [];
    this.trackers = {};
    const $ = (s) => this.shadowRoot.querySelector(s);
    $('#addcat').onclick = (e) => { e.preventDefault(); this.newCat(); }; // preventDefault — чтобы details не свернулся
    // ПКМ по «Состояние»: действия над всеми торрентами этого состояния (чужие не трогаем)
    $('#status').oncontextmenu = (e) => {
      e.preventDefault();
      const s = e.target.closest('.node')?.dataset.value || 'all';
      const hashes = this.list.filter((t) => statusMatch(t, s) && t.mine !== false).map((t) => t.hash);
      showMenu(e.clientX, e.clientY, this.torrentItems(hashes));
    };
    // ПКМ по списку категорий: по категории — всё меню, мимо неё («Все», пусто) — только «Добавить»
    $('#cats').oncontextmenu = (e) => {
      e.preventDefault();
      this.catMenu(e, this.cats.find((c) => c.name === e.target.closest('.node')?.dataset.value));
    };
    $('#addtag').onclick = () => this.addTag();
    $('#newtag').onkeydown = (e) => { if (e.key === 'Enter') this.addTag(); };
    document.addEventListener('torrents-updated', (e) => { this.list = e.detail.list; this.counts(); });
    document.addEventListener('torrents-changed', () => this.refresh());
  }

  async load() {
    this.classList.toggle('admin', (await api.me().catch(() => ({}))).role === 'admin');
    await this.refresh();
  }

  async refresh() {
    const [cats, tags, tr] = await Promise.all([api.categories(), api.tags(), api.trackersMap()]);
    this.cats = cats;
    this.tags = tags;
    this.trackers = tr;
    // выбранная категория/тег мог быть удалён
    if (this.sel.category && !cats.some((c) => c.name === this.sel.category)) this.sel.category = null;
    if (this.sel.tag && !tags.includes(this.sel.tag)) this.sel.tag = null;
    this.render();
    document.dispatchEvent(new CustomEvent('categories-changed', { detail: cats.map((c) => c.name) }));
    document.dispatchEvent(new CustomEvent('tags-changed', { detail: tags }));
  }

  emit() {
    document.dispatchEvent(new CustomEvent('filter-changed', { detail: { ...this.sel } }));
  }

  select(kind, value, btn) {
    this.classList.remove('open');  // на мобильном панель закрывается после выбора
    this.sel[kind] = value;
    this.shadowRoot.querySelectorAll(`[data-kind="${kind}"]`).forEach((n) => n.classList.toggle('active', n === btn));
    this.emit();
  }

  item(kind, label, value, { cnt = 0, depth = 0, title = '' } = {}) {
    const li = document.createElement('li');
    const b = document.createElement('button');
    b.className = 'node';
    b.dataset.kind = kind;
    b.dataset.value = value ?? '';
    b.style.paddingLeft = `${8 + depth * 14}px`;
    b.title = title;
    b.innerHTML = `<span class="name"></span>${cnt ? `<span class="cnt">${cnt}</span>` : ''}`;
    b.querySelector('.name').textContent = label;
    if (this.sel[kind] === value) b.classList.add('active');
    b.onclick = () => this.select(kind, value, b);
    li.appendChild(b);
    return li;
  }

  render() {
    const $ = (s) => this.shadowRoot.querySelector(s);
    // статус
    const st = $('#status');
    st.innerHTML = '';
    for (const [k, label] of STATUSES) {
      const li = this.item('status', label, k);
      li.querySelector('.node').classList.toggle('active', this.sel.status === k);
      st.appendChild(li);
    }
    // категории (дерево)
    const ul = $('#cats');
    ul.innerHTML = '';
    ul.appendChild(this.item('category', 'Все', null));
    const withCat = new Set(this.list.map((t) => t.category).filter(Boolean));
    // «Без …» создаём всегда — counts() прячет, пока таких нет (иначе узел не появляется после загрузки списка)
    ul.appendChild(this.item('category', 'Без категории', ''));
    const root = buildTree(this.cats.map((c) => c.name));
    const addNode = (node, depth, parentUl) => {
      for (const [name, child] of node.children) {
        const info = this.cats.find((c) => c.name === child.full);
        const li = this.item('category', name, child.full, {
          depth, cnt: this.count((t) => t.category && (t.category === child.full || t.category.startsWith(child.full + '/'))),
          title: child.full,
        });
        if (info?.limits) li.querySelector('.name').insertAdjacentHTML('afterend', '<span class="lim" title="Свои лимиты раздачи">∓</span>');
        li.appendChild(Object.assign(document.createElement('button'), { className: 'del', title: 'Удалить категорию', textContent: '×', onclick: (e) => { e.stopPropagation(); this.delCat(child.full); } }));
        parentUl.appendChild(li);
        if (child.children.size) {
          const sub = document.createElement('ul');
          parentUl.appendChild(sub);
          addNode(child, depth + 1, sub);
        }
      }
    };
    addNode(root, 0, ul);
    // теги
    const tg = $('#tags');
    tg.innerHTML = '';
    tg.appendChild(this.item('tag', 'Все', null));
    tg.appendChild(this.item('tag', 'Без тега', ''));
    for (const t of this.tags) {
      const li = this.item('tag', t, t, { cnt: this.count((x) => x.tags.includes(t)) });
      li.appendChild(Object.assign(document.createElement('button'), { className: 'del', title: 'Удалить тег', textContent: '×', onclick: (e) => { e.stopPropagation(); this.delTag(t); } }));
      tg.appendChild(li);
    }
    // трекеры
    const tk = $('#trackers');
    tk.innerHTML = '';
    tk.appendChild(this.item('tracker', 'Все', null));
    tk.appendChild(this.item('tracker', 'Без трекеров', ''));
    for (const host of Object.keys(this.trackers).sort()) {
      tk.appendChild(this.item('tracker', host, host, { cnt: this.count((x) => x.trackers.some((u) => hostOf(u) === host)) }));
    }
    this.counts();
  }

  count(pred) {
    return this.list.filter(pred).length;
  }

  counts() {
    // счётчики статусов и категорий — по свежему списку
    const st = this.shadowRoot.querySelector('#status');
    if (!st) return;
    for (const li of st.children) {
      const k = li.querySelector('.node').dataset.value;
      const c = this.list.filter((t) => statusMatch(t, k)).length;
      this.setCnt(li, c);
    }
    const all = (li) => li.querySelector('.name').textContent === 'Все'; // у «Все» и «Без …» value оба пустые — различаем по подписи
    for (const li of this.shadowRoot.querySelectorAll('#cats li')) {
      const v = li.querySelector('.node').dataset.value;
      const kind = all(li) ? () => true : v === '' ? (t) => !t.category : (t) => t.category && (t.category === v || t.category.startsWith(v + '/'));
      this.setCnt(li, this.count(kind));
    }
    const tagged = (t) => t.tags.length > 0;
    for (const li of this.shadowRoot.querySelectorAll('#tags li')) {
      const v = li.querySelector('.node').dataset.value;
      this.setCnt(li, all(li) ? this.list.length : v === '' ? this.count((t) => !tagged(t)) : this.count((t) => t.tags.includes(v)));
    }
    for (const li of this.shadowRoot.querySelectorAll('#trackers li')) {
      const v = li.querySelector('.node').dataset.value;
      this.setCnt(li, all(li) ? this.list.length : v === '' ? this.count((t) => !t.trackers.length) : this.count((t) => t.trackers.some((u) => hostOf(u) === v)));
    }
    // «Без категории/тега/трекеров» показываем только когда такие есть
    for (const [sel, pred] of [['#cats', (t) => !t.category], ['#tags', (t) => !t.tags.length], ['#trackers', (t) => !t.trackers.length]]) {
      for (const li of this.shadowRoot.querySelectorAll(`${sel} li`)) if (!all(li) && li.querySelector('.node').dataset.value === '') li.hidden = !this.list.some(pred);
    }
  }

  setCnt(li, c) {
    let e = li.querySelector('.cnt');
    if (!c) { e?.remove(); return; }
    if (!e) { e = document.createElement('span'); e.className = 'cnt'; li.querySelector('.node').appendChild(e); }
    e.textContent = c;
  }

  // parent задан — «Добавить вложенную», иначе — «Добавить категорию» (в корень)
  async newCat(parent = '') {
    const path = await newCategoryDialog(parent).catch((ex) => alert(ex.message));
    if (!path) return;
    await this.refresh();
    this.sel.category = path;
    this.render();
    this.emit();
  }

  // удаляется вместе с вложенными (бэкенд); торренты в них остаются без категории, файлы не трогаются
  async delCat(name) {
    const subs = this.cats.filter((c) => c.name.startsWith(name + '/')).length;
    if (!confirm(`Удалить категорию «${name}»${subs ? ` вместе с вложенными (${subs})` : ''}? Торренты в них останутся без категории, файлы не трогаются.`)) return;
    await api.deleteCategory(name).catch((ex) => alert(ex.message));
    this.refresh();
    document.dispatchEvent(new CustomEvent('torrents-changed'));
  }

  // торренты узла списка категорий: «Все» → все, «Без категории» → без категории, категория → она и вложенные (X ловит X/…)
  catTorrents(node) {
    const v = node.dataset.value;
    const match = node.querySelector('.name').textContent === 'Все' ? () => true : v === '' ? (t) => !t.category : (t) => t.category === v || t.category?.startsWith(v + '/');
    return this.list.filter((t) => t.mine !== false && match(t)).map((t) => t.hash);
  }

  // пункты «действия над торрентами» (общие для ПКМ по «Состоянию» и по «Категориям»); пустой список — всё серое
  torrentItems(hashes) {
    const n = hashes.length ? ` (${hashes.length})` : '';
    const act = (a) => () => document.querySelector('torrent-list').action(hashes, a);
    return [
      { label: `Запустить торренты${n}`, action: act('resume'), disabled: !hashes.length },
      { label: `Запустить торренты принудительно${n}`, action: act('force'), disabled: !hashes.length },
      { label: `Остановить торренты${n}`, action: act('pause'), disabled: !hashes.length },
      { sep: true },
      { label: `Удалить торренты${n}`, action: act('delete'), disabled: !hashes.length },
    ];
  }

  // ПКМ по списку категорий: info — категория под курсором (нет — «Все»/«Без категории»/пусто).
  // Сначала действия над торрентами узла, черта, затем управление категорией.
  // Админ видит чужие категории: ему только лимиты, создавать и удалять тут нечего
  catMenu(e, info) {
    const name = info?.name;
    const own = !this.classList.contains('admin');
    const node = e.target.closest('.node');
    const items = node ? [...this.torrentItems(this.catTorrents(node)), { sep: true }] : [];
    if (own) items.push({ label: 'Добавить категорию…', action: () => this.newCat() });
    if (name) {
      if (own) items.push({ label: 'Добавить вложенную…', action: () => this.newCat(name) });
      items.push({ label: 'Лимиты раздачи…', action: async () => {
        const lim = await limitsDialog(info.limits);
        if (lim === undefined) return;
        await api.setCategoryLimits(name, lim).catch((ex) => alert(ex.message));
        this.refresh();
      } });
      if (own) items.push({ label: 'Удалить категорию', action: () => this.delCat(name) });
    }
    if (items.length) showMenu(e.clientX, e.clientY, items);
  }

  async addTag() {
    const input = this.shadowRoot.querySelector('#newtag');
    const name = input.value.trim();
    if (!name) return;
    try {
      await api.addTag(name);
      input.value = '';
      this.refresh();
    } catch (ex) { alert(ex.message); }
  }

  async delTag(name) {
    if (!confirm(`Удалить тег «${name}»? Он пропадёт у всех торрентов.`)) return;
    await api.deleteTag(name).catch((ex) => alert(ex.message));
    this.refresh();
    document.dispatchEvent(new CustomEvent('torrents-changed'));
  }
}

const hostOf = (u) => u.split('://')[1]?.split(/[/:]/)[0] || u;
customElements.define('filter-sidebar', Sidebar);
