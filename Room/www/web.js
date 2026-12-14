'use strict';

const byId = id => document.getElementById(id);
const token = document.querySelector('meta[name="bridge-token"]').content;
const changeDialog = byId('change');
const panels = ['home', 'progress', 'room', 'closed'];
const steps = { starting: '正在启用虚拟网卡', joining: '正在联系房主', waiting: '等待房主确认' };
const numberFormat = new Intl.NumberFormat('zh-CN');
let state = null;
let online = false;
let pendingAction = '';
let stopped = false;
let pollTimer;
let feedbackTimer;
let generation = 0;
let lastMembers = '';

function showPanel(id) {
  for (const panel of panels) byId(panel).hidden = panel !== id;
  byId('role').hidden = id !== 'room';
}

function setText(id, text) {
  const node = byId(id);
  if (node.textContent !== text) node.textContent = text;
}

function setError(text) {
  setText('error', text);
  byId('error').hidden = !text;
}

function toast(message) {
  clearTimeout(feedbackTimer);
  setText('feedback', message);
  feedbackTimer = setTimeout(() => setText('feedback', ''), 3000);
}

function setOnline(active) {
  online = active;
  byId('service').classList.toggle('on', active);
  setText('service', stopped ? '已退出' : active ? '本地服务运行中' : '服务连接中断');
  byId('offline').hidden = active || stopped;
  if (!active && !stopped) {
    setText('offline', '暂时无法读取状态，正在重试。若已重新启动服务，请刷新此页。');
  }
}

function controls() {
  const locked = !online || !!pendingAction || stopped;
  for (const node of document.querySelectorAll('[data-action], #exit, #join, #address, #paste, #switch-role, #stop, #confirm-change')) {
    node.disabled = locked;
  }
  byId('create').disabled = locked || !state?.address;
}

function makeMember(person, waiting) {
  const item = document.createElement('li');
  if (waiting) {
    const code = document.createElement('strong');
    code.textContent = person.code;
    item.append(code);
    for (const [action, label] of [['deny', '拒绝'], ['allow', '允许']]) {
      const button = document.createElement('button');
      button.className = action === 'allow' ? 'primary' : 'secondary';
      button.textContent = label;
      button.setAttribute('aria-label', label + '核对码 ' + person.code + ' 的请求');
      button.dataset.action = action;
      button.dataset.id = person.id;
      item.append(button);
    }
  } else {
    item.textContent = person.ip;
    const role = document.createElement('span');
    role.textContent = person.ip.endsWith('.1') ? '房主' : '成员';
    item.append(role);
  }
  return item;
}

function renderMembers(data) {
  const key = JSON.stringify([data.phase, data.ip, data.peers]);
  if (key === lastMembers) return;
  lastMembers = key;
  const pending = data.peers.filter(person => person.pending);
  const active = data.peers.filter(person => !person.pending);
  byId('requests').hidden = data.phase !== 'hosting' || !pending.length;
  byId('pending').replaceChildren(...pending.map(person => makeMember(person, true)));
  byId('peers').replaceChildren(...active.map(person => makeMember(person, false)));
  byId('empty').hidden = active.length > 0 || pending.length > 0;
  setText('member-title', '其他成员（' + active.length + '）');
}

function renderRoom(data) {
  const hosting = data.phase === 'hosting';
  setText('role', hosting ? '我是房主' : '我是成员');
  setText('switch-role', hosting ? '切换为成员' : '切换为房主');
  setText('host-address', data.address);
  byId('copy').hidden = !hosting;
  setText('share-hint', hosting ? '把地址发给朋友，收到申请后核对六位数。' : '现在可以打开游戏，进入局域网模式。');
  setText('ip', data.ip);
  setText('sent', numberFormat.format(data.sent));
  setText('received', numberFormat.format(data.received));
  setText('stop', hosting ? '解散局域网' : '离开局域网');
  renderMembers(data);
  showPanel('room');
}

function sameRoom(left, right) {
  return left.phase === right.phase && left.ip === right.ip && left.address === right.address;
}

function render(data) {
  if (changeDialog.open && !sameRoom(state, data)) changeDialog.close();
  if (state?.phase !== data.phase) {
    setError('');
    window.scrollTo(0, 0);
  }
  state = data;
  setOnline(true);
  if (data.phase === 'idle' || data.phase === 'error') {
    showPanel('home');
    byId('no-address').hidden = !!data.address;
    if (data.phase === 'error') setError(data.message || '联机失败，请检查网络后重试。');
  } else if (data.phase === 'hosting' || data.phase === 'joined') {
    renderRoom(data);
  } else {
    showPanel('progress');
    byId('cancel').hidden = false;
    byId('verify').hidden = data.phase !== 'waiting';
    setText('code', data.code || '');
    setText('step', steps[data.phase] || '正在连接');
    setText('detail', data.message || '');
  }
  controls();
}

async function request(body) {
  const options = { headers: { 'X-Bridge-Token': token }, cache: 'no-store' };
  if (body) {
    options.method = 'POST';
    options.headers['Content-Type'] = 'application/json';
    options.body = JSON.stringify(body);
  } else {
    if (typeof AbortSignal.timeout === 'function') options.signal = AbortSignal.timeout(9000);
  }
  const result = await fetch(body ? '/api/action' : '/api/status', options);
  if (body?.action === 'quit' && result.ok) return;
  const data = await result.json();
  if (!result.ok || data.error) throw new Error(data.error || '请求失败，请刷新页面重试。');
  return data;
}

function schedulePoll() {
  clearTimeout(pollTimer);
  if (!stopped && !pendingAction) pollTimer = setTimeout(poll, 1200);
}

async function poll() {
  const current = generation;
  try {
    const data = await request();
    if (current === generation) render(data);
  } catch {
    if (current === generation) {
      setOnline(false);
      controls();
    }
  } finally {
    if (current === generation) schedulePoll();
  }
}

async function act(action, fields = {}, previousRoom = null) {
  if (pendingAction || stopped || !online) return;
  clearTimeout(pollTimer);
  generation++;
  pendingAction = action;
  controls();
  setError('');
  if (action === 'create' || action === 'join') {
    showPanel('progress');
    byId('verify').hidden = true;
    byId('cancel').hidden = true;
    setText('step', action === 'create' ? '正在创建局域网' : '正在加入局域网');
    setText('detail', '若 Windows 请求管理员权限，请确认以启用虚拟网卡。');
  }
  try {
    if (previousRoom) {
      // Another window can change rooms while the confirmation dialog is open.
      const current = await request();
      if (!sameRoom(previousRoom, current)) {
        render(current);
        toast('当前房间已变化，请重新选择。');
        return;
      }
      const ended = await request({ action: 'stop' });
      render(ended);
      if (action === 'stop' || ended.phase !== 'idle') return;
      showPanel('progress');
    }
    const data = await request({ action, ...fields });
    if (action === 'quit') {
      stopped = true;
      setOnline(false);
      showPanel('closed');
    } else {
      render(data);
      if (action === 'allow') toast('已允许加入，正在等待对方的虚拟网卡就绪。');
      if (action === 'deny') toast('已拒绝加入请求。');
    }
  } catch (error) {
    if (previousRoom) {
      try { render(await request()); }
      catch { setOnline(false); }
    } else if (state) render(state);
    setError(error.message === 'Failed to fetch' ? '请求未完成，请检查本地服务。' : error.message);
  } finally {
    pendingAction = '';
    controls();
    schedulePoll();
  }
}

// Canonicalize before releasing a working room, including bracketed or expanded IPv6.
function publicIPv6(raw) {
  const address = raw.trim().replace(/^\[([^\]]+)\]$/, '$1');
  if (!/^[23][0-9a-f]{3}:[0-9a-f:.]+$/i.test(address)) return '';
  try {
    return new URL('http://[' + address + ']/').hostname.slice(1, -1);
  } catch {
    return '';
  }
}

function openChange(switchRole) {
  const host = state.phase === 'hosting';
  const join = switchRole && host;
  const heading = switchRole ? byId('switch-role').textContent : byId('stop').textContent;
  setText('change-title', heading + (join ? '' : '？'));
  const effect = host ? '确认后会解散当前局域网，所有成员都会断开。' : '你将离开当前局域网，其他人可以继续联机。';
  const next = join ? '加入新房间还需对方同意。' : '新建房间时会临时放行 TCP 41891。';
  setText('change-effect', effect + (switchRole ? next : ''));
  setText('confirm-change', switchRole ? (host ? '解散并申请加入' : '离开并创建') : heading);
  byId('destination').hidden = !join;
  byId('next-address').disabled = !join;
  byId('change-error').hidden = true;
  byId('change-form').dataset.actionName = switchRole ? (host ? 'join' : 'create') : 'stop';
  changeDialog.showModal();
  if (join) byId('next-address').focus();
}

byId('next-address').addEventListener('input', () => { byId('change-error').hidden = true; });
byId('switch-role').addEventListener('click', () => openChange(true));
byId('stop').addEventListener('click', () => openChange(false));
byId('cancel-change').addEventListener('click', () => changeDialog.close());
byId('change-form').addEventListener('submit', event => {
  event.preventDefault();
  const action = event.currentTarget.dataset.actionName;
  const fields = {};
  if (action === 'join') {
    const address = publicIPv6(byId('next-address').value);
    if (!address || address === publicIPv6(state.address)) {
      setText('change-error', address ? '这是你当前房间的地址，请输入朋友的 IPv6。' : '请填写完整的公网 IPv6 地址。');
      byId('change-error').hidden = false;
      byId('next-address').focus();
      return;
    }
    fields.address = address;
    byId('next-address').value = '';
    byId('address').value = address;
  }
  changeDialog.close();
  void act(action, fields, state);
});

byId('create').addEventListener('click', () => act('create'));
byId('join-form').addEventListener('submit', event => {
  event.preventDefault();
  const address = publicIPv6(byId('address').value);
  if (!address) {
    setError('请粘贴完整的房主 IPv6 地址。');
    byId('address').focus();
    return;
  }
  void act('join', { address });
});
document.querySelector('main').addEventListener('click', event => {
  const button = event.target.closest('button[data-action]');
  if (!button) return;
  const { action, id } = button.dataset;
  void act(action, id ? { id } : {});
});
async function pasteAddress(input) {
  try {
    input.value = (await navigator.clipboard.readText()).trim();
    input.dispatchEvent(new Event('input'));
    input.focus();
  } catch {
    input.focus();
    const message = '请在输入框中按 Ctrl + V 粘贴地址。';
    if (changeDialog.open) {
      setText('change-error', message);
      byId('change-error').hidden = false;
    } else toast(message);
  }
}
byId('paste').addEventListener('click', () => pasteAddress(byId('address')));
byId('paste-next').addEventListener('click', () => pasteAddress(byId('next-address')));
byId('copy').addEventListener('click', async () => {
  try {
    await navigator.clipboard.writeText(state.address);
    toast('IPv6 已复制，可以发给朋友了。');
  } catch {
    const range = document.createRange();
    range.selectNodeContents(byId('host-address'));
    const selection = window.getSelection();
    selection.removeAllRanges();
    selection.addRange(range);
    toast('地址已选中，请按 Ctrl + C 复制。');
  }
});
byId('help').addEventListener('click', () => byId('guide').showModal());
byId('exit').addEventListener('click', () => byId('quit').showModal());
byId('confirm-quit').addEventListener('click', () => {
  byId('quit').close();
  void act('quit');
});
void poll();

// Only the browser needs a window frame. Its controls never issue room commands.
function setupPreview() {
  document.documentElement.classList.add('preview');
  const frame = document.body;
  const bar = byId('window-bar');
  const title = byId('window-title');
  const maximize = byId('maximize');
  const reopen = byId('reopen');
  bar.hidden = false;

  function toggleSize() {
    const full = frame.classList.toggle('maximized');
    maximize.title = full ? '还原' : '最大化';
    maximize.setAttribute('aria-label', maximize.title + '预览');
  }
  maximize.addEventListener('click', toggleSize);
  title.addEventListener('dblclick', toggleSize);
  function hidePreview(minimized) {
    reopen.textContent = minimized ? '还原 WGL2Bridge' : '重新打开 WGL2Bridge';
    reopen.classList.toggle('minimized', minimized);
    reopen.hidden = false;
    reopen.focus();
  }
  byId('minimize').addEventListener('click', () => hidePreview(true));
  byId('close-preview').addEventListener('click', () => hidePreview(false));
  reopen.addEventListener('click', () => {
    reopen.hidden = true;
    byId('help').focus({ preventScroll: true });
  });

  // Keep dialogs over the client area, even after the user moves the preview.
  function alignDialogs() {
    frame.style.setProperty('--height', frame.offsetHeight + 'px');
    const rect = frame.getBoundingClientRect();
    const top = Math.max(0, rect.top + bar.offsetHeight);
    const bottom = Math.max(0, window.innerHeight - rect.bottom);
    frame.style.setProperty('--dialog-top', top + 'px');
    frame.style.setProperty('--dialog-bottom', bottom + 'px');
    frame.style.setProperty('--dialog-left', Math.max(0, rect.left) + 'px');
    frame.style.setProperty('--dialog-right', Math.max(0, frame.parentElement.clientWidth - rect.right) + 'px');
  }
  new ResizeObserver(alignDialogs).observe(frame);
  window.addEventListener('resize', alignDialogs);
  window.addEventListener('scroll', alignDialogs);

  let offsetX, offsetY;
  title.addEventListener('pointerdown', event => {
    if (event.button !== 0 || !event.isPrimary || frame.classList.contains('maximized')) return;
    const rect = frame.getBoundingClientRect();
    offsetX = event.clientX - rect.left;
    offsetY = event.clientY - rect.top;
    title.setPointerCapture(event.pointerId);
  });
  title.addEventListener('pointermove', event => {
    if (!title.hasPointerCapture(event.pointerId) || !event.buttons) return;
    frame.style.setProperty('--x', (event.clientX - offsetX) + 'px');
    frame.style.setProperty('--y', (event.clientY - offsetY) + 'px');
    frame.classList.add('moved');
    alignDialogs();
  });
}

if (window.chrome?.webview) {
  document.documentElement.classList.add('desktop');
  new ResizeObserver(() => {
    window.chrome.webview.postMessage(Math.ceil(document.body.getBoundingClientRect().height));
  }).observe(document.body);
} else {
  setupPreview();
}
