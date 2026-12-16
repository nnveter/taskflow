// Непрерывная нагрузка через nginx на время деплоя (КР3): проверка отсутствия простоя.
// Запуск (сеть стенда, nginx по HTTPS):
//   docker run --rm --network taskflow_frontend -v ./tests/load:/scripts \
//     -e DURATION=90s grafana/k6 run /scripts/k6-deploy.js
// Два потока: /health (50 запросов/с, nginx не ограничивает) и чтение доски через API
// (10 запросов/с — ниже лимита limit_req 20 r/s для одного IP).
// По /health считается, какой цвет и какая версия ответили: так виден момент переключения.
import http from 'k6/http';
import { check } from 'k6';
import { Counter } from 'k6/metrics';

const BASE = __ENV.BASE_URL || 'https://nginx';
const DURATION = __ENV.DURATION || '90s';
// Счётчики создаются заранее (в init-контексте k6): цвет × версия
const SERVED = {};
for (const color of ['blue', 'green']) {
  for (const version of ['0.1.0', '0.2.0', '0.2.1', '0.2.2', '0.2.5']) {
    SERVED[`${color}/${version}`] = new Counter(`served_${color}_${version.replaceAll('.', '_')}`);
  }
}
const failed = new Counter('failed_requests');

export const options = {
  insecureSkipTLSVerify: true, // сертификат выпущен на localhost, а nginx в сети Docker называется nginx
  scenarios: {
    health: { executor: 'constant-arrival-rate', rate: 50, timeUnit: '1s', duration: DURATION,
      preAllocatedVUs: 20, exec: 'health' },
    board: { executor: 'constant-arrival-rate', rate: 10, timeUnit: '1s', duration: DURATION,
      preAllocatedVUs: 10, exec: 'board' },
  },
  thresholds: { http_req_failed: ['rate==0'] },
  summaryTrendStats: ['avg', 'p(95)', 'p(99)', 'max'],
};

export function setup() {
  const login = http.post(`${BASE}/api/v1/auth/login`,
    JSON.stringify({ email: 'salnikov@taskflow.local', password: 'Demo12345' }),
    { headers: { 'Content-Type': 'application/json' } });
  const auth = { headers: { Authorization: `Bearer ${login.json('data.token')}` } };
  const projectId = http.get(`${BASE}/api/v1/projects`, auth).json('data')[0].id;
  return { auth, projectId };
}

export function health() {
  const r = http.get(`${BASE}/health`, { tags: { name: 'health' } });
  const ok = check(r, { 'health 200': (res) => res.status === 200 });
  if (ok) {
    const b = r.json();
    SERVED[`${b.color}/${b.version}`]?.add(1);
  } else {
    failed.add(1, { endpoint: 'health', status: String(r.status) });
  }
}

export function board({ auth, projectId }) {
  const r = http.get(`${BASE}/api/v1/projects/${projectId}/tasks?per_page=50`, { ...auth, tags: { name: 'board' } });
  if (!check(r, { 'board 200': (res) => res.status === 200 })) {
    failed.add(1, { endpoint: 'board', status: String(r.status) });
  }
}

export function handleSummary(data) {
  const m = data.metrics;
  const lines = [
    `запросов всего:      ${m.http_reqs.values.count}`,
    `ошибок (не 2xx):     ${m.http_req_failed.values.passes} (${(m.http_req_failed.values.rate * 100).toFixed(2)}%)`,
    `время ответа p95:    ${m.http_req_duration.values['p(95)'].toFixed(1)} мс, p99: ${m.http_req_duration.values['p(99)'].toFixed(1)} мс, max: ${m.http_req_duration.values.max.toFixed(1)} мс`,
  ];
  const byColor = Object.entries(m)
    .filter(([k]) => k.startsWith('served_'))
    .map(([k, v]) => `  ${k.replace('served_', '').replace('_', ' v').replaceAll('_', '.')}: ${v.values.count}`);
  if (byColor.length) lines.push('ответы /health по цвету и версии:', ...byColor);
  return { stdout: `${lines.join('\n')}\n` };
}
