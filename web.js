const form = document.querySelector('#config');
const controls = form.elements;
const fields = ['Adapter', 'Peer', 'Local', 'Tap', 'Vni', 'Port'];
const token = document.querySelector('meta[name="bridge-token"]').content;
const result = document.querySelector('#result');
const statusText = document.querySelector('#status');
const output = document.querySelector('#output');
let ready = false;
let busy = false;
let pending = false;

async function api(path, payload) {
  const headers = { 'X-Bridge-Token': token };
  const options = { headers };
  if (payload) {
    headers['Content-Type'] = 'application/json';
    options.method = 'POST';
    options.body = JSON.stringify(payload);
  }
  const response = await fetch('/api/' + path, options);
  const data = await response.json();
  if (!response.ok) throw new Error(data.error || '本地服务请求失败。');
  return data;
}

function feedback(message, error = false) {
  result.textContent = message;
  result.classList.toggle('error', error);
}

function updateControls() {
  document.querySelector('#fields').disabled = !ready || pending || busy;
  document.querySelector('#stop').disabled = pending || !busy;
  document.querySelectorAll('[data-action="save"], [data-action="check"], #connect')
    .forEach(button => { button.disabled = !ready || pending || busy; });
}

async function setup(initial) {
  const data = await api('setup');
  const choices = data.adapters.map(name => {
    const option = document.createElement('option');
    option.value = name;
    return option;
  });
  document.querySelector('#adapters').replaceChildren(...choices);
  document.querySelector('#adapter-summary').textContent =
    choices.length ? '发现 ' + choices.length + ' 张 WireGuard 网卡' : '未发现 WireGuard 网卡';
  if (initial) {
    for (const field of [...fields, 'Exe']) controls[field].value = data.profile[field];
    document.querySelector('#permission').textContent = data.admin ? '管理员模式' : '普通权限 · 可保存与检查配置';
  }
  if (!controls.Adapter.value && choices.length === 1) controls.Adapter.value = choices[0].value;
}

async function refreshStatus() {
  const data = await api('status');
  busy = data.busy;
  statusText.textContent = data.status;
  statusText.parentElement.classList.toggle('active', busy);
  const nextOutput = data.details || '暂无引擎输出。';
  if (output.textContent !== nextOutput) output.textContent = nextOutput;
  updateControls();
}

async function act(action) {
  if (pending) return;
  if (action !== 'stop' && !form.checkValidity()) {
    const invalid = form.querySelector('input:invalid');
    const details = invalid?.closest('details');
    if (details) details.open = true;
    form.reportValidity();
    return;
  }
  const profile = Object.fromEntries(fields.map(field => [field, controls[field].value]));
  pending = true;
  updateControls();
  try {
    const data = await api('action', { action, profile, consent: controls.consent.checked });
    feedback(data.message);
    await refreshStatus();
  } catch (error) {
    feedback(error.message, true);
  } finally {
    pending = false;
    updateControls();
  }
}

form.addEventListener('submit', event => {
  event.preventDefault();
  void act('connect');
});
form.querySelectorAll('[data-action]').forEach(button => {
  button.addEventListener('click', () => void act(button.dataset.action));
});
document.querySelector('#refresh').addEventListener('click', async () => {
  try {
    await setup(false);
    feedback('网卡列表已刷新。');
  } catch (error) {
    feedback(error.message, true);
  }
});

async function poll() {
  try { await refreshStatus(); }
  catch { statusText.textContent = '本地服务不可用'; }
  finally { setTimeout(poll, 1400); }
}

setup(true).then(() => {
  ready = true;
  updateControls();
  void poll();
}).catch(error => {
  statusText.textContent = '读取配置失败';
  feedback(error.message, true);
});
