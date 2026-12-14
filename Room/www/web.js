'use strict';

const byId = id => document.getElementById(id);
const token = document.querySelector('meta[name="bridge-token"]').content;
const changeDialog = byId('change');
const panels = ['home', 'progress', 'room', 'closed'];
const steps = { starting: '正在准备联机', joining: '正在联系房主', waiting: '等待房主确认' };
const numberFormat = new Intl.NumberFormat('zh-CN');
const permissionHint = '如果 Windows 提示授权，请核对程序名称后再确认。';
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
  let status = '准备就绪';
  if (stopped) status = '已退出';
  else if (!active) status = '连接中断';
  else if (state.phase === 'hosting') status = '房间已开启';
  else if (state.phase === 'joined') status = '已加入房间';
  else if (steps[state.phase]) status = '连接中';
  else if (!state.address) status = '请检查网络';
  setText('service', status);
  byId('offline').hidden = active || stopped;
  if (!active && !stopped) {
    setText('offline', '暂时无法读取状态，正在重试。若已重新启动服务，请刷新此页。');
  }
}

function controls() {
  const locked = !online || !!pendingAction || stopped;
  for (const node of document.querySelectorAll('[data-action], #exit, #choose-join, #join, #address, #paste, #switch-role, #stop, #confirm-change')) {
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
  byId('member-title').hidden = !active.length;
  setText('member-title', '一起玩的朋友（' + active.length + '）');
}

function renderRoom(data) {
  const hosting = data.phase === 'hosting';
  setText('room-title', hosting ? '我的房间' : '朋友的房间');
  setText('role', hosting ? '我是房主' : '我是成员');
  setText('switch-role', hosting ? '加入朋友的房间' : '我来开房');
  setText('host-address', data.address);
  byId('copy').hidden = !hosting;
  setText('share-hint', hosting ? '把地址发给朋友，收到申请后再核对六位数字。' : '打开游戏，选择局域网模式就能一起玩了。');
  setText('ip', data.ip);
  setText('sent', numberFormat.format(data.sent));
  setText('received', numberFormat.format(data.received));
  setText('stop', hosting ? '解散房间' : '离开房间');
  renderMembers(data);
  showPanel('room');
}

function showDetails(visible) {
  byId('stats').hidden = !visible;
  byId('details').setAttribute('aria-expanded', String(visible));
}

byId('details').addEventListener('click', () => showDetails(byId('stats').hidden));

function sameRoom(left, right) {
  return left.phase === right.phase && left.ip === right.ip && left.address === right.address;
}

function render(data) {
  if (changeDialog.open && !sameRoom(state, data)) changeDialog.close();
  if (state?.phase !== data.phase) {
    setError('');
    setAddressError('');
    showDetails(false);
    clearTimeout(feedbackTimer);
    setText('feedback', '');
    window.scrollTo(0, 0);
  }
  if (!state || data.phase === 'idle' && state.phase !== 'idle') showJoinForm(false);
  state = data;
  byId('demo-accept').hidden = !demoRequest || data.phase !== 'waiting';
  setOnline(true);
  if (data.phase === 'idle' || data.phase === 'error') {
    showPanel('home');
    byId('no-address').hidden = !!data.address;
    if (data.phase === 'error' && byId('address-error').hidden) {
      setError(data.message || '联机失败，请检查网络后重试。');
    }
  } else if (data.phase === 'hosting' || data.phase === 'joined') {
    renderRoom(data);
  } else {
    showPanel('progress');
    byId('cancel').hidden = false;
    byId('verify').hidden = data.phase !== 'waiting';
    setText('code', data.code || '');
    setText('step', steps[data.phase] || '正在连接');
    setText('detail', data.message || (data.phase === 'starting' ? permissionHint : ''));
  }
  controls();
}

// The preview uses the same renderer and actions, but never contacts the room API in demo mode.
function setupDemo() {
  const own = '2001:db8:21:7::1';
  const friend = '2001:db8:21:7::8';
  const ip = number => '10.252.56.' + number;
  const scene = byId('scene');
  let room;

  function loadScene(name, address = friend) {
    scene.value = name;
    room = { phase: 'idle', address: own, ip: '', peers: [], sent: 0, received: 0 };
    if (['requests', 'empty', 'full', 'member'].includes(name)) {
      const member = name === 'member';
      const self = member ? 3 : 1;
      room.phase = member ? 'joined' : 'hosting';
      room.ip = ip(self);
      if (member) room.address = address;
      const count = name === 'full' ? 16 : name === 'empty' ? 1 : 4;
      for (let n = 1; n <= count; n++) {
        if (n !== self) room.peers.push({ ip: ip(n) });
      }
      if (name === 'requests') {
        room.peers.push({ id: '5', pending: true, code: '061842' },
                        { id: '6', pending: true, code: '735290' });
      }
      if (count > 1) Object.assign(room, { sent: 12854, received: 9361 });
    } else if (name === 'waiting') {
      Object.assign(room, { phase: 'waiting', address, code: '028179' });
    } else if (name === 'error') {
      Object.assign(room, { phase: 'error', message: '没能连上房主。请确认房间还开着，再试一次。' });
    } else if (name === 'offline') room.address = '';
    byId('address').value = friend;
    byId('next-address').value = friend;
  }

  function reset() {
    stopped = false;
    state = null;
    loadScene(scene.value);
    render(room);
    schedulePoll();
  }

  byId('demo-tools').hidden = false;
  byId('demo-accept').onclick = () => {
    loadScene('member', room.address);
    render(room);
  };
  scene.onchange = reset;
  byId('demo-reset').onclick = reset;
  loadScene('home');

  return command => {
    switch (command?.action) {
      case 'create': loadScene('requests'); break;
      case 'stop': loadScene('home'); break;
      case 'join': loadScene('waiting', command.address); break;
      case 'allow':
      case 'deny':
        room.peers = room.peers.filter(person => person.id !== command.id);
        if (command.action === 'allow') room.peers.push({ ip: ip(command.id) });
        break;
      case 'quit': break;
      case undefined:
        if (room.peers.length) {
          room.sent += 7;
          room.received += 4;
        }
        break;
      default: throw new Error('模拟模式暂不支持此操作。');
    }
    return room;
  };
}

const preview = !window.chrome?.webview && location.port === '17895';
const demoRequest = preview && location.hash === '#demo' ? setupDemo() : null;
if (preview) {
  document.querySelector('.preview-tools').hidden = false;
  byId('try-demo').hidden = !!demoRequest;
  window.addEventListener('hashchange', () => {
    if ((location.hash === '#demo') !== !!demoRequest) location.reload();
  });
}

async function request(body) {
  if (demoRequest) return demoRequest(body);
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
    setText('step', action === 'create' ? '正在开房' : '正在加入房间');
    setText('detail', permissionHint);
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
      byId('demo-accept').hidden = true;
      setOnline(false);
      showPanel('closed');
    } else {
      render(data);
      if (action === 'allow') toast('已同意，等朋友连上就可以玩了。');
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
  const effect = host ? '确认后会解散当前房间，所有人都会断开。' : '你将离开当前房间，其他人可以继续玩。';
  const next = join ? '加入新房间还需对方同意。' : '随后会创建你自己的房间。';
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
      setText('change-error', address ? '这是你自己的房间，请粘贴朋友发来的地址。' : '请粘贴完整的房间地址（IPv6）。');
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

function showJoinForm(open) {
  byId('choose').hidden = open;
  byId('join-form').hidden = !open;
  setAddressError('');
}

byId('choose-join').addEventListener('click', () => {
  showJoinForm(true);
  byId('address').focus();
  byId('address').select();
});
byId('back-home').addEventListener('click', () => {
  showJoinForm(false);
  byId('choose-join').focus();
});
byId('join-form').addEventListener('keydown', event => {
  if (event.key === 'Escape' && !event.isComposing) byId('back-home').click();
});

function setAddressError(message) {
  setText('address-error', message);
  byId('address-error').hidden = !message;
  byId('address').setAttribute('aria-invalid', String(!!message));
}

byId('address').addEventListener('input', () => setAddressError(''));
byId('create').addEventListener('click', () => act('create'));
byId('join-form').addEventListener('submit', event => {
  event.preventDefault();
  const address = publicIPv6(byId('address').value);
  if (!address || address === publicIPv6(state.address)) {
    setError('');
    let message = '请粘贴朋友发来的完整房间地址（IPv6）。';
    if (!byId('address').value.trim()) message = '先粘贴朋友发来的房间地址。';
    else if (address) message = '这是本机的地址，请粘贴朋友发来的房间地址。';
    setAddressError(message);
    byId('address').focus();
    return;
  }
  setAddressError('');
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
    const text = (await navigator.clipboard.readText()).trim();
    if (!text || text.length > input.maxLength) throw new Error('invalid clipboard');
    input.value = text;
    input.dispatchEvent(new Event('input'));
    input.focus();
  } catch {
    input.focus();
    const message = '请在输入框中按 Ctrl + V 粘贴地址。';
    if (changeDialog.open) {
      setText('change-error', message);
      byId('change-error').hidden = false;
    } else setAddressError(message);
  }
}
byId('paste').addEventListener('click', () => pasteAddress(byId('address')));
byId('paste-next').addEventListener('click', () => pasteAddress(byId('next-address')));
byId('copy').addEventListener('click', async () => {
  try {
    await navigator.clipboard.writeText(state.address);
    toast('房间地址已复制，发给朋友就可以了。');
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
  const frame = document.querySelector('.app-window');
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
