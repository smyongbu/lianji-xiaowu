// 开发页直接读取正式 www，沿用正在运行的本机房间、授权和操作接口。
import { createServer } from 'node:http';
import { readFile } from 'node:fs/promises';
import { randomBytes } from 'node:crypto';

const host = '127.0.0.1:17895';
const backend = 'http://127.0.0.1:17891';
const token = randomBytes(32).toString('hex');
const assets = new Map([
  ['/', ['www/index.html', 'text/html; charset=utf-8']],
  ['/style.css', ['www/style.css', 'text/css; charset=utf-8']],
  ['/web.js', ['www/web.js', 'text/javascript; charset=utf-8']],
  ['/font.otf', ['../fonts/SourceHanSansSC-Regular.otf', 'font/otf']],
  ['/medium.otf', ['../fonts/SourceHanSansSC-Medium.otf', 'font/otf']]
]);

async function sessionToken() {
  const page = await fetch(backend, { redirect: 'error', signal: AbortSignal.timeout(3000) });
  const key = (await page.text()).match(/name="bridge-token" content="([0-9A-F]{64})"/)?.[1];
  if (!key) throw new Error('未连接到本机联机程序。');
  return key;
}

let key;
const server = createServer(async (req, res) => {
  res.setHeader('Cache-Control', 'no-store');
  res.setHeader('Content-Type', 'application/json; charset=utf-8');
  res.setHeader('X-Content-Type-Options', 'nosniff');
  res.setHeader('Content-Security-Policy', "default-src 'self'; style-src 'self' 'unsafe-inline'; frame-ancestors 'none'; form-action 'none'; base-uri 'none'");
  if (req.headers.host !== host) return res.writeHead(403).end();
  try {
    const asset = assets.get(req.url);
    if (asset && req.method === 'GET') {
      const [path, type] = asset;
      const content = await readFile(new URL(path, import.meta.url));
      res.setHeader('Content-Type', type);
      if (type === 'font/otf') res.setHeader('Cache-Control', 'private, max-age=86400');
      return res.end(req.url === '/' ? content.toString().replace('__BRIDGE_TOKEN__', token) : content);
    }
    if (req.headers['x-bridge-token'] !== token) return res.writeHead(403).end();
    const action = req.method === 'POST' && req.url === '/api/action';
    if (!action && !(req.method === 'GET' && req.url === '/api/status')) return res.writeHead(404).end();
    let body;
    if (action) {
      if (req.headers.origin !== 'http://' + host) return res.writeHead(403).end();
      const size = Number(req.headers['content-length']);
      if (!(size > 0 && size <= 2048)) return res.writeHead(400).end();
      const chunks = [];
      for await (const chunk of req) chunks.push(chunk);
      body = Buffer.concat(chunks);
    }
    key ??= await sessionToken();
    const response = await fetch(backend + req.url, {
      method: req.method, body, redirect: 'error',
      headers: { 'X-Bridge-Token': key, 'Content-Type': 'application/json', Origin: backend }
    });
    if (response.status === 403) key = undefined;
    res.writeHead(response.status).end(await response.text());
  } catch {
    key = undefined;
    res.writeHead(503).end(JSON.stringify({ error: '请先启动本机联机服务。' }));
  }
});
server.listen(17895, '127.0.0.1');
