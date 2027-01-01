// «＋ Добавить» в шапке → диалог: magnet/infohash и/или .torrent-файлы (можно несколько), категория, теги, «на паузе».
import { api } from './api.js';
import { formDialog, toast } from './ctxmenu.js';
import { catLabel, newCategoryDialog } from './sidebar.js';

const NEW = '__new';
const options = (cats) => [['', '— без категории —'], ...cats.map((c) => [c, catLabel(c)]), [NEW, '+ новая…']];

export async function addTorrentDialog() {
  const cats = (await api.categories().catch(() => [])).map((c) => c.name);
  const v = await formDialog('Добавить торрент', [
    { name: 'link', label: 'Ссылка', placeholder: 'magnet:?xt=urn:btih:… или infohash', hint: 'и/или файлы — добавится всё' },
    { name: 'files', label: '.torrent', type: 'file', accept: '.torrent', multiple: true, hint: 'можно выбрать несколько' },
    { name: 'category', label: 'Категория', type: 'select', value: '', options: options(cats), hint: 'папка, куда качать; нет нужной — «+ новая…»' },
    { name: 'tags', label: 'Теги', placeholder: 'через запятую', hint: 'метки для фильтра в сайдбаре, на закачку не влияют' },
    { name: 'paused', label: 'на паузе', type: 'check', hint: 'добавить, но не начинать качать' },
  ], {
    // «+ новая…» — категорию создаём вторым диалогом поверх этого: выбранные файлы programmatically не восстановить
    mount: (d) => {
      const sel = d.querySelector('select[name=category]');
      sel.onchange = async () => {
        if (sel.value !== NEW) return;
        const path = await newCategoryDialog(cats).catch((ex) => toast(ex.message, true));
        if (path) {
          cats.push(path);
          sel.replaceChildren(...options(cats).map(([val, label]) => Object.assign(document.createElement('option'), { value: val, textContent: label })));
        }
        sel.value = path || '';
      };
    },
  });
  if (!v) return;
  const link = v.link.trim();
  if (!link && !v.files.length) return toast('Укажите ссылку или выберите .torrent-файлы', true);
  const tags = v.tags.split(',').map((s) => s.trim()).filter(Boolean);
  const jobs = v.files.map((f) => [f.name, () => api.addTorrentFile(f, v.category, tags, v.paused)]);
  if (link) jobs.push([link, () => api.addTorrent(link, v.category, tags, v.paused)]);
  let added = 0;
  const errs = [];
  for (const [name, job] of jobs) {
    try { await job(); added++; } catch (ex) { errs.push(`${jobs.length > 1 ? name + ': ' : ''}${ex.message}`); }
  }
  if (added) document.dispatchEvent(new CustomEvent('torrents-changed'));
  toast([added && `Добавлено: ${added}`, ...errs].filter(Boolean).join('\n'), !!errs.length);
}
