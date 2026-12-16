// TaskFlow — клиентская часть (vanilla JS, без сборщика)
const API = '/api/v1';
const STATUSES = [
  ['todo', 'К выполнению'],
  ['in_progress', 'В работе'],
  ['review', 'На проверке'],
  ['done', 'Готово'],
];
const PRIORITY_LABELS = { critical: 'Критический', high: 'Высокий', medium: 'Средний', low: 'Низкий' };
const ROLE_LABELS = { owner: 'Владелец', manager: 'Менеджер', member: 'Участник', viewer: 'Наблюдатель' };
const ACTION_LABELS = {
  'project.created': 'создал(а) проект',
  'project.updated': 'изменил(а) проект',
  'task.created': 'создал(а) задачу',
  'task.updated': 'изменил(а) задачу',
  'task.status_changed': 'перевёл(а) задачу',
  'task.deleted': 'удалил(а) задачу',
  'comment.added': 'прокомментировал(а)',
  'member.added': 'добавил(а) участника',
  'member.removed': 'исключил(а) участника',
  'github.imported': 'синхронизировал(а) задачи из GitHub',
};
const SEARCH_DEBOUNCE_MS = 300;

const app = document.getElementById('app');
const session = {
  get token() { return localStorage.getItem('tf_token'); },
  get user() { return JSON.parse(localStorage.getItem('tf_user') || 'null'); },
  save(token, user) { localStorage.setItem('tf_token', token); localStorage.setItem('tf_user', JSON.stringify(user)); },
  clear() { localStorage.removeItem('tf_token'); localStorage.removeItem('tf_user'); },
};

class ApiError extends Error {
  constructor(status, message) { super(message); this.status = status; }
}

async function api(path, { method = 'GET', body } = {}) {
  const headers = { Accept: 'application/json' };
  if (body !== undefined) headers['Content-Type'] = 'application/json';
  if (session.token) headers.Authorization = `Bearer ${session.token}`;
  let res;
  try {
    res = await fetch(API + path, { method, headers, body: body === undefined ? undefined : JSON.stringify(body) });
  } catch {
    throw new ApiError(0, 'Сервер недоступен. Проверьте подключение.');
  }
  const text = await res.text();
  if (res.ok && !text) return null; // 201/204 без тела
  let json = null;
  try { json = JSON.parse(text); } catch { /* не-JSON ответ, например от nginx */ }
  if (res.status === 401 && path !== '/auth/login') {
    session.clear();
    location.hash = '#/login';
  }
  // 429 от nginx (limit_req) приходит без JSON — показываем общее сообщение; 429 от API
  // (например, исчерпан лимит GitHub) содержит конкретную причину и время повтора
  if (res.status === 429 && !json?.error) throw new ApiError(429, 'Слишком много запросов, попробуйте позже');
  if (!res.ok || !json?.success) throw new ApiError(res.status, json?.error?.message || `Ошибка ${res.status}`);
  return json;
}

// ---------- утилиты ----------
const el = (tag, attrs = {}, ...children) => {
  const node = document.createElement(tag);
  Object.entries(attrs).forEach(([k, v]) => {
    if (k === 'class') node.className = v;
    else if (k.startsWith('on')) node.addEventListener(k.slice(2), v);
    else if (k === 'dataset') Object.assign(node.dataset, v);
    else node.setAttribute(k, v);
  });
  children.flat().forEach((c) => node.append(c instanceof Node ? c : document.createTextNode(String(c ?? ''))));
  return node;
};
const mount = (tplId) => { app.replaceChildren(document.getElementById(tplId).content.cloneNode(true)); };
const toast = (msg) => {
  const t = document.getElementById('toast');
  t.textContent = msg; t.hidden = false;
  clearTimeout(toast.timer);
  toast.timer = setTimeout(() => { t.hidden = true; }, 3000);
};
const fmtDate = (d) => new Date(d).toLocaleDateString('ru-RU', { day: '2-digit', month: 'short' });
const fmtTime = (d) => new Date(d).toLocaleString('ru-RU', { day: '2-digit', month: 'short', hour: '2-digit', minute: '2-digit' });
const isOverdue = (t) => t.due_date && t.status !== 'done' && new Date(t.due_date) < new Date(new Date().toDateString());
const debounce = (fn, ms) => { let id; return (...a) => { clearTimeout(id); id = setTimeout(() => fn(...a), ms); }; };
const issueRef = (url) => `#${url.split('/').pop()}`;
const formData = (form) => Object.fromEntries(new FormData(form).entries());

// ---------- аутентификация ----------
function renderAuth() {
  mount('tpl-auth');
  let mode = 'login';
  const form = document.getElementById('auth-form');
  const errorBox = document.getElementById('auth-error');
  app.querySelectorAll('.tab').forEach((tab) => tab.addEventListener('click', () => {
    mode = tab.dataset.mode;
    app.querySelectorAll('.tab').forEach((t) => t.classList.toggle('active', t === tab));
    app.querySelectorAll('.register-only').forEach((n) => { n.hidden = mode !== 'register'; });
    form.querySelector('button[type=submit]').textContent = mode === 'login' ? 'Войти' : 'Зарегистрироваться';
    errorBox.hidden = true;
  }));
  form.addEventListener('submit', async (e) => {
    e.preventDefault();
    const data = formData(form);
    const body = mode === 'login' ? { email: data.email, password: data.password } : data;
    try {
      const res = await api(`/auth/${mode}`, { method: 'POST', body });
      session.save(res.data.token, res.data.user);
      location.hash = '#/projects';
    } catch (err) {
      errorBox.textContent = err.status === 401 ? 'Неверный e-mail или пароль' : err.message;
      errorBox.hidden = false;
    }
  });
}

// ---------- список проектов ----------
async function renderProjects() {
  mount('tpl-projects');
  const list = document.getElementById('project-list');
  const form = document.getElementById('project-form');
  document.getElementById('new-project').addEventListener('click', () => {
    form.hidden = !form.hidden;
    if (!form.hidden) form.name.focus();
  });
  form.addEventListener('submit', async (e) => {
    e.preventDefault();
    try {
      const res = await api('/projects', { method: 'POST', body: formData(form) });
      location.hash = `#/projects/${res.data.id}`;
    } catch (err) { toast(err.message); }
  });
  const { data } = await api('/projects');
  if (!data.length) {
    list.replaceChildren(el('p', { class: 'empty' }, 'Проектов пока нет — создайте первый!'));
    return;
  }
  list.replaceChildren(...data.map((p) => el('a', { class: 'card project-card', href: `#/projects/${p.id}` },
    el('h2', { class: 'card-title' }, p.name, p.is_archived ? el('span', { class: 'badge' }, ' архив') : ''),
    el('p', { class: 'muted' }, p.description || 'Без описания'),
    el('small', { class: 'muted' }, `Обновлён ${fmtTime(p.updated_at)}`))));
}

// ---------- доска проекта ----------
const board = { projectId: null, members: [], tasks: [], role: null };

async function renderBoard(projectId) {
  mount('tpl-board');
  board.projectId = projectId;
  const [{ data: info }, { data: members }] = await Promise.all([
    api(`/projects/${projectId}`), api(`/projects/${projectId}/members`),
  ]);
  board.members = members;
  board.role = info.my_role;
  document.getElementById('project-name').textContent = info.project.name;
  document.getElementById('project-desc').textContent = info.project.description;
  document.title = `${info.project.name} — TaskFlow`;

  const assigneeFilter = document.getElementById('filter-assignee');
  assigneeFilter.append(...members.map((m) => el('option', { value: m.user_id }, m.full_name)));

  const reload = () => loadTasks().catch((err) => toast(err.message));
  document.getElementById('search').addEventListener('input', debounce(reload, SEARCH_DEBOUNCE_MS));
  document.getElementById('filter-priority').addEventListener('change', reload);
  assigneeFilter.addEventListener('change', reload);
  document.getElementById('new-task').addEventListener('click', () => openTask(null));
  document.getElementById('new-task').hidden = board.role === 'viewer';
  document.getElementById('toggle-side').addEventListener('click', () => {
    const side = document.getElementById('side');
    side.hidden = !side.hidden;
    if (!side.hidden) loadSide();
  });
  document.getElementById('member-form').addEventListener('submit', addMember);
  const canImport = board.role === 'owner' || board.role === 'manager';
  document.getElementById('github-import').hidden = !canImport;
  document.getElementById('github-import').addEventListener('click', openGithubImport);
  await Promise.all([loadTasks(), loadStats()]);
}

async function loadTasks() {
  const params = new URLSearchParams({ per_page: '100' });
  const q = document.getElementById('search').value.trim();
  const priority = document.getElementById('filter-priority').value;
  const assignee = document.getElementById('filter-assignee').value;
  if (q) params.set('q', q);
  if (priority) params.set('priority', priority);
  if (assignee) params.set('assignee_id', assignee);
  const { data } = await api(`/projects/${board.projectId}/tasks?${params}`);
  board.tasks = data;
  drawBoard();
}

function drawBoard() {
  const columns = STATUSES.map(([status, title]) => {
    const items = board.tasks.filter((t) => t.status === status);
    const col = el('div', { class: 'column', dataset: { status } },
      el('h2', {}, title, el('span', { class: 'badge' }, items.length)),
      ...items.map(taskCard));
    col.addEventListener('dragover', (e) => { e.preventDefault(); col.classList.add('drop'); });
    col.addEventListener('dragleave', () => col.classList.remove('drop'));
    col.addEventListener('drop', (e) => {
      e.preventDefault();
      col.classList.remove('drop');
      moveTask(e.dataTransfer.getData('text/plain'), status);
    });
    return col;
  });
  document.getElementById('board').replaceChildren(...columns);
}

function taskCard(t) {
  const card = el('article', { class: 'task', draggable: board.role !== 'viewer', tabindex: '0', dataset: { priority: t.priority, id: t.id } },
    el('div', { class: 'task-title' }, t.title),
    el('div', { class: 'task-meta' },
      el('span', {}, t.assignee_name || 'Не назначена'),
      t.due_date ? el('span', { class: isOverdue(t) ? 'late' : '' }, `до ${fmtDate(t.due_date)}`) : '',
      t.external_url ? el('span', { class: 'gh', title: 'Импортирована из GitHub' }, `GitHub ${issueRef(t.external_url)}`) : ''));
  card.addEventListener('dragstart', (e) => e.dataTransfer.setData('text/plain', t.id));
  card.addEventListener('click', () => openTask(t));
  card.addEventListener('keydown', (e) => { if (e.key === 'Enter') openTask(t); });
  return card;
}

async function moveTask(id, status) {
  const task = board.tasks.find((t) => t.id === id);
  if (!task || task.status === status) return;
  const previous = task.status;
  board.tasks = board.tasks.map((t) => (t.id === id ? { ...t, status } : t)); // оптимистичное обновление
  drawBoard();
  try {
    await api(`/tasks/${id}`, { method: 'PATCH', body: { status } });
    loadStats();
  } catch (err) {
    board.tasks = board.tasks.map((t) => (t.id === id ? { ...t, status: previous } : t));
    drawBoard();
    toast(err.message);
  }
}

async function loadStats() {
  const { data } = await api(`/projects/${board.projectId}/stats`);
  const s = data.stats;
  const total = s.todo + s.in_progress + s.review + s.done;
  const progress = total ? Math.round((s.done / total) * 100) : 0;
  document.getElementById('stats').replaceChildren(
    el('div', { class: 'stat' }, el('b', {}, total), 'всего'),
    el('div', { class: 'stat' }, el('b', {}, `${progress}%`), 'готово'),
    el('div', { class: 'stat overdue' }, el('b', {}, s.overdue), 'просрочено'));
}

async function loadSide() {
  const [{ data: members }, { data: activity }] = await Promise.all([
    api(`/projects/${board.projectId}/members`), api(`/projects/${board.projectId}/activity`),
  ]);
  document.getElementById('members').replaceChildren(...members.map((m) => el('li', {},
    el('div', {}, m.full_name, ' ', el('span', { class: 'badge' }, ROLE_LABELS[m.role])),
    el('small', { class: 'muted' }, m.email))));
  document.getElementById('activity').replaceChildren(...activity.map((a) => el('li', {},
    el('b', {}, a.user_name || 'Система'), ` ${ACTION_LABELS[a.action] || a.action} `,
    a.payload?.title ? `«${a.payload.title}»` : '',
    a.payload?.repo ? `${a.payload.repo}: создано ${a.payload.created}, обновлено ${a.payload.updated}` : '',
    el('div', { class: 'muted' }, fmtTime(a.created_at)))));
}

async function addMember(e) {
  e.preventDefault();
  try {
    await api(`/projects/${board.projectId}/members`, { method: 'POST', body: formData(e.target) });
    e.target.reset();
    toast('Участник добавлен');
    loadSide();
  } catch (err) { toast(err.message); }
}

// ---------- импорт из GitHub (КР4) ----------
const ghDialog = document.getElementById('github-dialog');
const ghForm = document.getElementById('github-form');

async function loadGithubHistory() {
  const { data } = await api(`/projects/${board.projectId}/integrations/github`);
  document.getElementById('github-history').replaceChildren(...(data.length ? data.map((s) => el('li', {},
    el('b', {}, s.repo), ` (${s.state_filter}) — ${fmtTime(s.last_synced_at)}: `,
    s.last_result.not_modified ? 'без изменений'
      : `создано ${s.last_result.created}, обновлено ${s.last_result.updated}, без изменений ${s.last_result.unchanged}`))
    : [el('li', { class: 'muted' }, 'Импорт ещё не выполнялся')]));
}

function openGithubImport() {
  ghForm.reset();
  document.getElementById('github-error').hidden = true;
  document.getElementById('github-result').hidden = true;
  loadGithubHistory().catch((err) => toast(err.message));
  ghDialog.showModal();
}

ghForm.addEventListener('submit', async (e) => {
  if (e.submitter?.value === 'cancel') return;
  e.preventDefault();
  const errorBox = document.getElementById('github-error');
  const result = document.getElementById('github-result');
  const submit = document.getElementById('github-submit');
  errorBox.hidden = true;
  submit.disabled = true;
  submit.textContent = 'Импорт…';
  try {
    const body = { repo: ghForm.repo.value.trim(), state: ghForm.state.value, force: ghForm.force.checked };
    const { data: r } = await api(`/projects/${board.projectId}/integrations/github/import`, { method: 'POST', body });
    result.replaceChildren(r.not_modified
      ? el('p', {}, `Репозиторий ${r.repo} не изменился с прошлого импорта (ответ 304, лимит GitHub не расходуется).`)
      : el('p', {}, `${r.repo}: получено ${r.fetched}, создано задач ${r.created}, обновлено ${r.updated}, `
        + `без изменений ${r.unchanged}, пропущено pull request ${r.skipped_pull_requests} — за ${r.duration_ms} мс.`
        + (r.truncated ? ' Загружены первые 300 issues.' : '')));
    result.hidden = false;
    await Promise.all([loadTasks(), loadStats(), loadGithubHistory()]);
  } catch (err) {
    errorBox.textContent = err.message;
    errorBox.hidden = false;
  } finally {
    submit.disabled = false;
    submit.textContent = 'Импортировать';
  }
});

// ---------- карточка задачи ----------
const dialog = document.getElementById('task-dialog');
const taskForm = document.getElementById('task-form');
let editing = null;

function openTask(task) {
  editing = task;
  taskForm.reset();
  document.getElementById('task-error').hidden = true;
  document.getElementById('task-dialog-title').textContent = task ? 'Редактирование задачи' : 'Новая задача';
  taskForm.assignee_id.replaceChildren(el('option', { value: '' }, '— не назначена —'),
    ...board.members.map((m) => el('option', { value: m.user_id }, m.full_name)));
  if (task) {
    ['title', 'description', 'status', 'priority'].forEach((k) => { taskForm[k].value = task[k]; });
    taskForm.assignee_id.value = task.assignee_id || '';
    taskForm.due_date.value = task.due_date || '';
  }
  const readOnly = board.role === 'viewer';
  taskForm.querySelectorAll('input, select, textarea').forEach((n) => { n.disabled = readOnly; });
  document.getElementById('task-save').hidden = readOnly;
  document.getElementById('task-delete').hidden = !task || readOnly;
  document.getElementById('comments-block').hidden = !task;
  const source = document.getElementById('task-source');
  source.hidden = !task?.external_url;
  if (task?.external_url) {
    source.replaceChildren('Источник: ', el('a', { href: task.external_url, target: '_blank', rel: 'noopener noreferrer' },
      `issue ${issueRef(task.external_url)} в GitHub ↗`));
  }
  if (task) loadComments(task.id);
  dialog.showModal();
}

async function loadComments(taskId) {
  const { data } = await api(`/tasks/${taskId}/comments`);
  document.getElementById('comments').replaceChildren(...(data.length ? data.map((c) => el('li', {},
    el('b', {}, c.author_name), ' ', el('small', { class: 'muted' }, fmtTime(c.created_at)),
    el('div', {}, c.body))) : [el('li', { class: 'muted' }, 'Комментариев пока нет')]));
}

document.getElementById('comment-send').addEventListener('click', async () => {
  const input = document.getElementById('comment-input');
  if (!editing || !input.value.trim()) return;
  try {
    await api(`/tasks/${editing.id}/comments`, { method: 'POST', body: { body: input.value } });
    input.value = '';
    loadComments(editing.id);
  } catch (err) { toast(err.message); }
});

taskForm.addEventListener('submit', async (e) => {
  if (e.submitter?.value === 'cancel') return;
  e.preventDefault();
  const d = formData(taskForm);
  const body = {
    title: d.title, description: d.description, priority: d.priority,
    assignee_id: d.assignee_id || null, due_date: d.due_date || null,
  };
  try {
    if (editing) {
      await api(`/tasks/${editing.id}`, { method: 'PATCH', body: { ...body, status: d.status } });
    } else {
      const res = await api(`/projects/${board.projectId}/tasks`, { method: 'POST', body });
      if (d.status !== 'todo') await api(`/tasks/${res.data.id}`, { method: 'PATCH', body: { status: d.status } });
    }
    dialog.close();
    toast(editing ? 'Задача сохранена' : 'Задача создана');
    await Promise.all([loadTasks(), loadStats()]);
  } catch (err) {
    const box = document.getElementById('task-error');
    box.textContent = err.message;
    box.hidden = false;
  }
});

document.getElementById('task-delete').addEventListener('click', async () => {
  if (!editing || !confirm(`Удалить задачу «${editing.title}»?`)) return;
  try {
    await api(`/tasks/${editing.id}`, { method: 'DELETE' });
    dialog.close();
    toast('Задача удалена');
    await Promise.all([loadTasks(), loadStats()]);
  } catch (err) { toast(err.message); }
});

// ---------- маршрутизация ----------
async function route() {
  const hash = location.hash || '#/projects';
  const loggedIn = Boolean(session.token);
  document.getElementById('nav').hidden = !loggedIn;
  document.getElementById('whoami').textContent = session.user?.full_name || '';
  if (!loggedIn) { renderAuth(); return; }
  try {
    const match = hash.match(/^#\/projects\/([0-9a-f-]{36})$/);
    if (match) await renderBoard(match[1]);
    else await renderProjects();
  } catch (err) {
    app.replaceChildren(el('p', { class: 'empty' }, err.message));
  }
}

document.getElementById('logout').addEventListener('click', () => {
  session.clear();
  location.hash = '#/login';
});
window.addEventListener('hashchange', route);
route();
