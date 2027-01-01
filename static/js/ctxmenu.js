// Общее контекстное меню (light DOM) и простой диалог формы.
// showMenu(x, y, [{label, action, disabled, checked, sep}])
// formDialog(title, fields | pages, {submit, readonly}) -> Promise<values|null>
//   fields: [{name, label, type: text|number|select|check|textarea|heading|html|file, value, placeholder, options, hint, step, min, html, accept, multiple}]
//   file → значение = [File, …] (несколько — multiple: true)
//   pages:  [{label, fields}] — PageControl (список страниц слева); значения собираются со всех страниц
//   opts.mount(dialog) — после открытия: повесить свои кнопки на html-поле
// toast(msg, err) — тост снизу справа

let menu = null;

export function showMenu(x, y, items) {
  closeMenu();
  menu = document.createElement('div');
  menu.id = 'ctxmenu';
  menu.className = 'ctxmenu';
  for (const it of items) {
    if (it.sep) { menu.appendChild(Object.assign(document.createElement('div'), { className: 'sep' })); continue; }
    const b = document.createElement('button');
    b.textContent = (it.checked ? '✓ ' : '') + it.label;
    b.disabled = !!it.disabled;
    b.onclick = (e) => { e.stopPropagation(); closeMenu(); it.action?.(); };
    menu.appendChild(b);
  }
  document.body.appendChild(menu);
  const { innerWidth: W, innerHeight: H } = window;
  const r = menu.getBoundingClientRect();
  menu.style.left = `${Math.min(x, W - r.width - 8)}px`;
  menu.style.top = `${Math.min(y, H - r.height - 8)}px`;
}

export function closeMenu() {
  menu?.remove();
  menu = null;
}

document.addEventListener('pointerdown', (e) => { if (menu && !menu.contains(e.target)) closeMenu(); });
document.addEventListener('keydown', (e) => { if (e.key === 'Escape') closeMenu(); });
window.addEventListener('blur', closeMenu);

export const ask = (title, value = '') => prompt(title, value);

let toastTimer = null;
export function toast(msg, err = false, ms = err ? 6000 : 3000) {
  const t = document.getElementById('toast');
  t.textContent = msg;
  t.classList.toggle('err', err);
  t.hidden = false;
  clearTimeout(toastTimer);
  toastTimer = setTimeout(() => { t.hidden = true; }, ms);
}

export function formDialog(title, fields, opts = {}) {
  return new Promise((resolve) => {
    const multi = !!fields[0]?.fields;
    const pages = multi ? fields : [{ fields }];
    const d = document.createElement('dialog');
    const head = document.createElement('header');
    head.innerHTML = '<h1></h1>';
    head.firstChild.textContent = title;
    // display:contents — форма не ломает flex-раскладку диалога (шапка / тело / подвал), но Enter в поле работает
    const form = document.createElement('form');
    form.method = 'dialog';
    form.style.display = 'contents';
    const body = document.createElement('div');
    body.className = 'dlg-body';
    if (multi) body.innerHTML = '<div class="pc"><nav class="pc-nav"></nav><div class="pc-pages"></div></div>';
    // страницы — окно одного размера независимо от страницы (тело прокручивается, подвал на месте)
    if (multi) { d.style.width = 'min(780px, 94vw)'; d.style.height = 'min(460px, 90vh)'; }
    const nav = body.querySelector('.pc-nav');
    const pagesBox = body.querySelector('.pc-pages') || body;
    const inputs = {};
    const pageEls = [];
    pages.forEach((pg, idx) => {
      const page = document.createElement('div');
      page.className = 'page';
      page.hidden = idx > 0;
      const grid = document.createElement('div');
      grid.className = 'grid';
      page.appendChild(grid);
      for (const f of pg.fields) {
        if (f.type === 'heading') {
          const h = document.createElement('h3');
          h.textContent = f.label;
          grid.appendChild(h);
          continue;
        }
        if (f.type === 'html') {
          // произвольная разметка на всю строку (кнопки, ссылки) — значения не собирает
          const box = document.createElement('div');
          box.className = 'full html';
          if (f.name) { inputs[f.name] = box; box.classList.add(f.name); }
          box.innerHTML = f.html;
          grid.appendChild(box);
          continue;
        }
        const label = document.createElement('label');
        label.textContent = f.label;
        let input;
        if (f.type === 'select') {
          input = document.createElement('select');
          for (const [v, l] of f.options) input.appendChild(Object.assign(document.createElement('option'), { value: v, textContent: l }));
          input.value = f.value ?? f.options[0][0];
        } else if (f.type === 'check') {
          // «☑ подпись» — на всю строку
          input = document.createElement('input');
          input.type = 'checkbox';
          input.checked = !!f.value;
          input.name = f.name;
          inputs[f.name] = input;
          const wrap = document.createElement('label');
          wrap.className = 'check';
          wrap.append(input, document.createTextNode(f.label));
          grid.appendChild(wrap);
          if (f.hint) grid.appendChild(Object.assign(document.createElement('div'), { className: 'hint full', textContent: f.hint }));
          continue;
        } else if (f.type === 'file') {
          // value файлу не присваиваем — браузер запрещает; в close заберём .files
          input = document.createElement('input');
          input.type = 'file';
          input.accept = f.accept || '';
          input.multiple = !!f.multiple;
        } else if (f.type === 'textarea') {
          input = document.createElement('textarea');
          input.rows = f.rows || 5;
          input.value = f.value ?? '';
        } else {
          input = document.createElement('input');
          input.type = f.type || 'text';
          input.value = f.value ?? '';
          if (f.placeholder) input.placeholder = f.placeholder;
          if (f.step) input.step = f.step;
          if (f.min !== undefined) input.min = f.min;
        }
        input.name = f.name;
        inputs[f.name] = input;
        if (f.type === 'textarea') {
          // многострочное поле — на всю ширину, подпись сверху
          const wrap = document.createElement('div');
          wrap.className = 'full';
          wrap.append(label, input);
          if (f.hint) wrap.appendChild(Object.assign(document.createElement('div'), { className: 'hint', textContent: f.hint }));
          grid.appendChild(wrap);
          continue;
        }
        grid.appendChild(label);
        grid.appendChild(input);
        if (f.hint) grid.appendChild(Object.assign(document.createElement('div'), { className: 'hint', textContent: f.hint }));
      }
      pagesBox.appendChild(page);
      pageEls.push(page);
      if (nav) {
        const b = document.createElement('button');
        b.type = 'button';
        b.textContent = pg.label;
        if (idx === 0) b.className = 'on';
        b.onclick = () => {
          pageEls.forEach((p, i) => { p.hidden = i !== idx; });
          [...nav.children].forEach((x, i) => x.classList.toggle('on', i === idx));
        };
        nav.appendChild(b);
      }
    });
    const foot = document.createElement('div');
    foot.className = 'dlg-foot';
    const ok = Object.assign(document.createElement('button'), { textContent: opts.submit || 'ОК', className: 'primary' });
    ok.hidden = !!opts.readonly;
    if (opts.readonly) for (const i of Object.values(inputs)) i.disabled = true;
    const cancel = Object.assign(document.createElement('button'), { textContent: opts.readonly ? 'Закрыть' : 'Отмена', type: 'button' });
    cancel.onclick = () => d.close(null);
    foot.append(cancel, ok);
    form.append(body, foot);
    d.append(head, form);
    d.addEventListener('close', () => {
      if (d.returnValue === 'ok') {
        const out = {};
        for (const [k, i] of Object.entries(inputs)) {
          out[k] = i.type === 'checkbox' ? i.checked : i.type === 'file' ? [...i.files] : (i.type === 'number' || i.type === 'range') ? Number(i.value) : i.value;
        }
        resolve(out);
      } else resolve(null);
      d.remove();
    });
    form.addEventListener('submit', (e) => { e.preventDefault(); d.close('ok'); });
    // клик по фону — закрыть
    d.addEventListener('click', (e) => { if (e.target === d) d.close(null); });
    document.body.appendChild(d);
    d.showModal();
    opts.mount?.(d);
  });
}

/// Список строк через запятую; null = отмена
export const askList = async (title, values) => {
  const v = prompt(title, values.join(', '));
  if (v === null) return null;
  return v.split(',').map((s) => s.trim()).filter(Boolean);
};
