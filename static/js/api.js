// Обёртки над REST. 401 -> событие 'auth-required' (показываем логин).

async function req(method, url, body, raw = false) {
  const opts = { method, headers: {} };
  if (body !== undefined) {
    if (body instanceof FormData || body instanceof Blob) opts.body = body;
    else {
      opts.headers['Content-Type'] = 'application/json';
      opts.body = JSON.stringify(body);
    }
  }
  const r = await fetch(url, opts);
  if (r.status === 401) {
    document.dispatchEvent(new CustomEvent('auth-required'));
    throw new Error('unauthorized');
  }
  if (!r.ok) {
    const text = await r.text();
    throw new Error(text || r.status);
  }
  if (raw) return r;
  const ct = r.headers.get('content-type') || '';
  return ct.includes('json') ? r.json() : r.text();
}

const q = (params) => {
  const u = new URLSearchParams();
  for (const [k, v] of Object.entries(params)) if (v !== undefined && v !== null && v !== '') u.set(k, v);
  const s = u.toString();
  return s ? `?${s}` : '';
};
const T = (hash) => `/torrents/${encodeURIComponent(hash)}`;

let meP = null; // промис /me (сбрасывается при новом входе — api.js грузится первым, слушатель сработает раньше прочих)
document.addEventListener('auth-ok', () => { meP = null; });
export const api = {
  login: (user, pass) => req('POST', '/login', { user, pass }),
  logout: () => req('POST', '/logout'),
  me: () => (meP ||= req('GET', '/me')), // кто я — кэшируем (нужно для сообщений)

  // торренты
  torrents: (category) => req('GET', '/torrents' + q({ category })),
  torrent: (hash) => req('GET', T(hash)),
  addTorrent: (magnet, category, tags = [], paused = false) =>
    req('POST', '/torrents', { magnet, category: category || null, tags, paused }),
  addTorrentFile: (file, category, tags = [], paused = false) => {
    const fd = new FormData();
    fd.append('file', file);
    if (category) fd.append('category', category);
    if (tags.length) fd.append('tags', tags.join(','));
    if (paused) fd.append('paused', 'true');
    return req('POST', '/torrents/file', fd);
  },
  deleteTorrent: (hash, deleteFiles) => req('DELETE', `${T(hash)}?delete_files=${!!deleteFiles}`),
  pause: (hash) => req('POST', `${T(hash)}/pause`),
  resume: (hash, force) => req('POST', `${T(hash)}/resume${force ? '?force=true' : ''}`), // force — принудительно, вне очереди
  setCategory: (hash, category) => req('POST', `${T(hash)}/category`, { category }),
  shareTorrent: (hash, shared) => req('POST', `${T(hash)}/share`, { shared }), // расшарить всем (файлы → shared/) / убрать из общих
  setTags: (hash, tags) => req('POST', `${T(hash)}/tags`, { tags }),
  setLimits: (hash, limits) => req('POST', `${T(hash)}/limits`, { limits }),
  setSpeed: (hash, dl_limit, up_limit, restart = false) => req('POST', `${T(hash)}/speed`, { dl_limit, up_limit, restart }),
  setPriority: (hash, action) => req('POST', `${T(hash)}/priority`, { action }),
  // детали
  peers: (hash) => req('GET', `${T(hash)}/peers`),
  trackers: (hash) => req('GET', `${T(hash)}/trackers`),
  addTrackers: (hash, urls) => req('POST', `${T(hash)}/trackers`, { urls }),
  removeTrackers: (hash, urls) => req('DELETE', `${T(hash)}/trackers`, { urls }),
  torrentFiles: (hash) => req('GET', `${T(hash)}/files`),
  setFiles: (hash, body) => req('POST', `${T(hash)}/files`, body),
  exportTorrent: (hash) => req('GET', `${T(hash)}/torrent`, undefined, true),
  // файл прямо из торрента (HTTP Range) — для <video>/<audio>, без скачивания на диск
  streamUrl: (hash, file) => `${T(hash)}/stream/${file}`,

  // категории / теги / трекеры
  categories: () => req('GET', '/categories'),
  addCategory: (name) => req('POST', '/categories', { name }),
  deleteCategory: (name) => req('DELETE', `/categories/${encodeURIComponent(name)}`),
  setCategoryLimits: (name, limits) => req('POST', `/categories/${encodeURIComponent(name)}/limits`, { limits }),
  tags: () => req('GET', '/tags'),
  addTag: (name) => req('POST', '/tags', { name }),
  deleteTag: (name) => req('DELETE', `/tags/${encodeURIComponent(name)}`),
  trackersMap: () => req('GET', '/trackers'),

  // система
  transfer: () => req('GET', '/transfer'),
  setAlt: (on) => req('POST', '/transfer/alt', { on }),
  setLimits: (body) => req('POST', '/transfer/limits', body),
  settings: () => req('GET', '/settings'),
  updateCheck: () => req('GET', '/api/update/check'),
  qbtImport: (body) => req('POST', '/import/qbittorrent', body),
  qbtImportStatus: () => req('GET', '/import/qbittorrent'),
  saveSettings: (s) => req('POST', '/settings', s),
  log: (lastId = 0) => req('GET', '/log' + q({ last_id: lastId })),
  stats: () => req('GET', '/stats'),
  createTorrent: (body) => req('POST', '/torrents/create', body, true),

  // файлы
  files: (path) => req('GET', '/files' + q({ path })),
  deleteFile: (path) => req('DELETE', '/files' + q({ path })),

  // пользователи
  users: () => req('GET', '/users'),
  addUser: (user, pass, role) => req('POST', '/users', { user, pass, role }),
  deleteUser: (name) => req('DELETE', `/users/${encodeURIComponent(name)}`),
  setPassword: (name, pass) => req('POST', `/users/${encodeURIComponent(name)}/password`, { pass }),
};
