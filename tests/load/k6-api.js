// Нагрузочный тест TaskFlow API (k6).
// Запуск: docker run --rm --network taskflow_frontend -v ./tests/load:/scripts \
//   -e BASE_URL=http://app-blue:8080 grafana/k6 run /scripts/k6-api.js   (цвет — активный, см. deploy.sh status)
import http from 'k6/http';
import { check, sleep } from 'k6';

const BASE = __ENV.BASE_URL || 'http://app-blue:8080';
const EMAIL = __ENV.EMAIL || 'salnikov@taskflow.local';
const PASSWORD = __ENV.PASSWORD || 'Demo12345';
// Пауза между итерациями: 0.5 с — «живой» пользователь, 0 — стресс-режим
const THINK_TIME = Number(__ENV.THINK_TIME ?? 0.5);

export const options = {
  scenarios: {
    board_users: {
      executor: 'ramping-vus',
      startVUs: 0,
      stages: [
        { duration: '10s', target: 50 },
        { duration: '30s', target: 100 },
        { duration: '10s', target: 0 },
      ],
    },
  },
  thresholds: {
    http_req_failed: ['rate<0.01'],
    http_req_duration: ['p(95)<300'],
    checks: ['rate>0.99'],
  },
};

export function setup() {
  const res = http.post(`${BASE}/api/v1/auth/login`, JSON.stringify({ email: EMAIL, password: PASSWORD }), {
    headers: { 'Content-Type': 'application/json' },
  });
  const token = res.json('data.token');
  const auth = { headers: { Authorization: `Bearer ${token}` } };
  const projects = http.get(`${BASE}/api/v1/projects`, auth).json('data');
  return { auth, projectId: projects[0].id };
}

// Типичный сценарий пользователя: открыть доску, посмотреть статистику, поискать задачу
export default function ({ auth, projectId }) {
  const board = http.get(`${BASE}/api/v1/projects/${projectId}/tasks?per_page=100`, auth);
  check(board, { 'доска 200': (r) => r.status === 200 });
  const stats = http.get(`${BASE}/api/v1/projects/${projectId}/stats`, auth);
  check(stats, { 'статистика 200': (r) => r.status === 200 });
  const search = http.get(`${BASE}/api/v1/projects/${projectId}/tasks?q=${encodeURIComponent('тесты')}`, auth);
  check(search, { 'поиск 200': (r) => r.status === 200 });
  if (THINK_TIME > 0) sleep(THINK_TIME);
}
