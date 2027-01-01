'use strict';

const byId = id => document.getElementById(id);
const token = document.querySelector('meta[name="bridge-token"]').content;
const joinDialog = byId('join-dialog');
const changeDialog = byId('change');
const panels = ['home', 'progress', 'room'];
const steps = { maintenance: '正在清理联机组件', starting: '正在准备联机', joining: '正在联系房主', waiting: '等待房主确认' };
const numberFormat = new Intl.NumberFormat('zh-CN');
const permissionHint = '如果 Windows 提示授权，请核对程序名称后再确认。';
let state = null;
let online = false;
let pendingAction = '';
let pollTimer;
let feedbackTimer;
let generation = 0;
let lastMembers = '';

// Keep the default cat separate from the local profile used on the home and room screens.
const defaultPortrait = document.querySelector('#choose .portrait').cloneNode(true);

function setupAvatar() {
  const key = 'bridge-room.avatar';
  const dialog = byId('avatar-dialog');
  const preview = byId('avatar-preview');
  const save = byId('avatar-save');
  const presets = byId('avatar-presets');
  const profiles = document.querySelectorAll('#avatar-edit .portrait, .profile .portrait');
  // Preset indices are persisted locally and sent with join requests. Append new entries.
  const art = [
    ['小猫', '#b9a6ed'],
    ['玉兔', '#efa5b9',
      '<path fill="#fffaf3" d="M5 3h4v7h6V3h4v9h2v7h-3v2H6v-2H3v-7h2z"/><path fill="#ff9cae" d="M6 4h2v6H6zm10 0h2v6h-2z"/>'],
    ['棕熊', '#f7d18a',
      '<path fill="#bd7746" d="M3 4h5v3h8V4h5v6h-1v8h-3v3H7v-3H4v-8H3z"/><path fill="#fff1cd" d="M9 15h6v5H9z"/>'],
    ['星际机器人', '#505087',
      '<path fill="#87a0e5" d="M11 3h2v5h7v4h2v5h-2v3H4v-3H2v-5h2V8h7z"/><path fill="#fff" d="M6 10h12v8H6z"/><path fill="#ff806c" d="M10 2h4v4h-4z"/>'],
    ['小青蛙', '#94c8eb',
      '<path fill="#72d291" d="M4 6h6v3h4V6h6v5h2v7h-3v2H5v-2H2v-7h2z"/><path fill="#edffdd" d="M5 16h14v3H5z"/>'],
    ['小企鹅', '#94ded6',
      '<path fill="#353960" d="M8 3h8v2h3v4h2v10h-3v2H6v-2H3V9h2V5h3z"/><path fill="#fff" d="M6 9h5v2h2V9h5v10H6z"/><path fill="#ffb03e" d="M10 15h4v2h-4z"/>'],
    ['小狐狸', '#367578',
      '<path fill="#ee793b" d="M2 3h4v2h2v2h8V5h2V3h4v13h-3v2h-3v2H8v-2H5v-2H2z"/>' +
      '<path fill="#743e49" d="M3 5h2v2h2v2H3zm18 0h-2v2h-2v2h4z"/>' +
      '<path fill="#fff5dc" d="M2 13h4v1h3v1h6v-1h3v-1h4v3h-3v2h-3v2H8v-2H5v-2H2z"/>'],
    ['熊猫', '#b9d890',
      '<path fill="#35354b" d="M2 5h2V3h4v2h1v5H2zm20 0h-2V3h-4v2h-1v5h7z"/>' +
      '<path fill="#fffdf4" d="M7 5h10v2h3v3h2v7h-2v2h-3v2H7v-2H4v-2H2v-7h2V7h3z"/>' +
      '<path fill="#48455c" d="M6 10h4v5H5v-4h1zm12 0h-4v5h5v-4h-1z"/>' +
      '<path fill="#fff" d="M6 11h2v1H6zm10 0h2v1h-2z"/>'],
    ['小鸡', '#f39a77',
      '<path fill="#ff7760" d="M9 7V3h2V1h3v3h3v3z"/>' +
      '<path fill="#ffc638" d="M7 6h10v2h3v3h2v7h-3v2H5v-2H2v-7h2V8h3z"/>' +
      '<path fill="#ffe370" d="M7 6h10v2h2v9H5V8h2z"/>' +
      '<path fill="#ed8234" d="M10 14h4v1h1v2H9v-2h1z"/>'],
    ['小章鱼', '#475c9e',
      '<path fill="#f37998" d="M8 3h8v2h3v3h2v9h2v3h-5v-2h-2v3h-3v-3h-2v3H8v-3H6v2H1v-3h2V8h2V5h3z"/>' +
      '<path fill="#ffc6c8" d="M6 7h2V6h3v2H8v2H6zm4 7h4v4h-4z"/>' +
      '<path fill="#d84b73" d="M11 15h2v2h-2z"/>'],
    ['红蘑菇', '#76b79c',
      '<path fill="#ffecc4" d="M5 11h14v7h-2v3H7v-3H5z"/>' +
      '<path fill="#eb5159" d="M8 2h8v2h3v2h2v3h2v4h-5v-2H6v2H1V9h2V6h2V4h3z"/>' +
      '<path fill="#fff9e5" d="M10 4h4v4h-4zM4 8h3v3H4zm13 0h3v3h-3z"/>'],
    ['小鲸鱼', '#f8d8c0',
      '<path fill="#42bedd" d="M11 8V5H8V3H6V1h4v2h2v1h1V2h4v2h-2v2h-2v2z"/>' +
      '<path fill="#588ae8" d="M7 7h10v2h2v4h2v-2h2v6h-3v2h-3v2H6v-2H3v-2H1v-5h2V9h4z"/>' +
      '<path fill="#f1fcff" d="M3 16h16v2h-2v2H6v-2H3z"/>' +
      '<path fill="#a5dcff" d="M5 10h2V9h3v2H5z"/>']
  ];
  const icons = art.map(([name, color, body], index) => {
    const icon = defaultPortrait.cloneNode(true);
    icon.style.backgroundColor = color;
    if (body) {
      icon.firstElementChild.innerHTML = body +
        '<path fill="#282645" d="M7 12h2v3H7zm8 0h2v3h-2zm-4 4h2v1h-2z"/><path fill="#ff9ba2" d="M5 15h3v1H5zm11 0h3v1h-3z"/>';
    }
    const button = document.createElement('button');
    button.type = 'button';
    button.title = name;
    button.setAttribute('aria-label', name);
    button.append(icon);
    button.onclick = () => select(index);
    presets.append(button);
    return icon;
  });

  let current = 0, selected = 0;
  function paint(node, index) {
    node.replaceChildren(icons[index].firstElementChild.cloneNode(true));
    node.style.backgroundColor = icons[index].style.backgroundColor;
  }
  function select(index) {
    selected = index;
    setText('avatar-error', '');
    paint(preview, index);
    [...presets.children].forEach((button, i) => button.setAttribute('aria-pressed', String(i === index)));
  }
  function apply(index) {
    current = index;
    for (const node of profiles) paint(node, index);
  }

  byId('avatar-edit').onclick = () => {
    select(current);
    dialog.showModal();
  };
  byId('avatar-cancel').onclick = () => dialog.close();
  save.onclick = () => {
    try {
      localStorage.setItem(key, String(selected));
    } catch {
      setText('avatar-error', '本机存储不可用，头像未保存。');
      return;
    }
    apply(selected);
    dialog.close();
  };

  try {
    const index = Number(localStorage.getItem(key));
    if (Number.isInteger(index) && icons[index]) apply(index);
  } catch { /* Keep the default cat when storage is unavailable. */ }
  return {
    current: () => current,
    paintRequest(node, index) {
      if (Number.isInteger(index) && index >= 0 && index < icons.length) paint(node, index);
    }
  };
}
const avatars = setupAvatar();

const nicknameInput = byId('nickname');
const nicknameKey = 'bridge-room.nickname';
const nicknameHint = '创建或加入房间时自动保存';
let savedNickname = '';
try { savedNickname = localStorage.getItem(nicknameKey) || ''; }
catch { /* Storage can be disabled by the browser. */ }
nicknameInput.value = savedNickname;

function saveNickname() {
  const name = nicknameInput.value.trim();
  const invalid = name.length > 24 ||
    /[\u0000-\u001f\u007f-\u009f\u061c\u200e\u200f\u2028-\u202e\u2066-\u2069\uD800-\uDFFF]/u.test(name);
  nicknameInput.setAttribute('aria-invalid', String(invalid));
  if (invalid) {
    setText('nickname-status', '昵称最多 24 个字符，且不能包含换行或控制字符。');
    return null;
  }

  if (name !== savedNickname) {
    try {
      if (name) localStorage.setItem(nicknameKey, name);
      else localStorage.removeItem(nicknameKey);
      savedNickname = name;
      setText('nickname-status', name ? '昵称已保存' : '昵称已清除');
    } catch {
      setText('nickname-status', '无法保存到此客户端，此次仍可使用。');
    }
  }
  nicknameInput.value = name;
  byId('save-nickname').disabled = name === savedNickname;
  return name;
}

nicknameInput.addEventListener('input', () => {
  nicknameInput.removeAttribute('aria-invalid');
  byId('save-nickname').disabled = nicknameInput.value.trim() === savedNickname;
  setText('nickname-status', nicknameHint);
});

byId('nickname-form').addEventListener('submit', event => {
  event.preventDefault();
  if (saveNickname() === null) nicknameInput.focus();
});

function showPanel(id) {
  if (id !== 'home' && joinDialog.open) joinDialog.close();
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
  updateSetupStatus();
  if (!active) {
    roomTalk.close();
  }
  byId('service').classList.toggle('on', active);
  let status = '准备就绪';
  if (!active) status = '连接中断';
  else if (state.phase === 'hosting') status = state.acceptingRequests === false ? '已暂停接收新申请' : '房间已开启';
  else if (state.phase === 'joined') status = '已加入房间';
  else if (state.phase === 'checking') status = '等待手机验证';
  else if (steps[state.phase]) status = '连接中';
  else if (!state.address) status = '请检查网络';
  setText('service', status);
  byId('offline').hidden = active;
  byId('join-offline').hidden = active;
  byId('online-count').hidden = !active;
  byId('settings-offline').hidden = active;
  if (!active) {
    setText('offline', '暂时无法读取状态，正在重试。若已重新启动服务，请刷新此页。');
  }
}

function controls() {
  const locked = !online || !!pendingAction;
  for (const node of document.querySelectorAll('[data-action], [data-resume-task], .send-to-peer, #choose-join, #join, #address, #paste, #switch-role, #stop, #confirm-change')) {
    node.disabled = locked;
  }
  byId('create').disabled = locked || !state?.address;
  const cleanup = byId('cleanup-network');
  cleanup.hidden = state?.networkCleanupSupported !== true || !['idle', 'error'].includes(state?.phase);
  cleanup.disabled = locked || !!demoRequest;
  byId('test-access').disabled = byId('access-retry').disabled = locked;
  byId('access-close').disabled = byId('access-dismiss').disabled = !!pendingAction;
  byId('accept-requests').disabled = locked || state?.phase !== 'hosting';
  for (const input of fileControls) input.disabled = locked || !state?.fileSettings;
  byId('receive-limit').disabled = locked || !state?.fileSettings?.acceptIncoming;
  for (const { group, roomKey } of permissions) {
    group.disabled = locked || state?.phase !== 'hosting' || typeof state?.[roomKey] !== 'boolean';
  }
  if (!online) {
    for (const scope of settings.querySelectorAll('.permission-heading span'))
      setText(scope.id, '连接中断，正在重试');
  }
  syncPeerPermissions();
  if (state?.memberFilesAllowed === false) byId('send-route').disabled = true;
  byId('open-receive-folder').disabled = locked || !!demoRequest;
  byId('edit-folder').disabled = locked;
  for (const node of folderControls) node.disabled = locked || pickingFolder;
  if (pickingFolder) locationSelect.disabled = true;
  byId('file-settings-unavailable').hidden = online && !!state?.fileSettings;
  setText('file-settings-unavailable', online ? '请更新本机联机服务后再设置文件传输。' : '连接中断，正在重试。');
}

function updateRoute(line, person) {
  const label = { direct: '直连', relay: '房主转发', tcp: 'TCP 直连' }[person.route];
  const ms = Number.isFinite(person.latencyMs) ? person.latencyMs + ' ms' : '测速中';
  const text = label ? label + ' · ' + ms : '连接中';
  if (line.textContent !== text) line.textContent = text;
  line.dataset.path = person.route || '';
  line.title = person.route === 'relay' ?
    '游戏数据经房主转发，直连恢复后自动切回' :
    person.route === 'tcp' ? '与房主通过 TCP 加密连接' : '当前游戏通路的往返延迟';
}

function portrait(person) {
  const avatar = defaultPortrait.cloneNode(true);
  avatar.dataset.tone = person.pending ? 'guest' : String(Number(person.ip.split('.').pop()) % 5);
  if (person.pending) avatars.paintRequest(avatar, person.avatar);
  return avatar;
}

function makeMember(person, waiting) {
  const item = document.createElement('li');
  const identity = document.createElement('div');
  identity.className = 'member-identity';
  item.append(portrait(person), identity);
  if (person.nickname || waiting) {
    const name = document.createElement('bdi');
    name.textContent = person.nickname || '新朋友';
    identity.append(name);
  }
  if (waiting) {
    const code = document.createElement('strong');
    code.className = 'member-code';
    code.textContent = person.code;
    identity.append(code);
    for (const [action, label] of [['deny', '拒绝'], ['allow', '允许']]) {
      const button = document.createElement('button');
      button.className = action === 'allow' ? 'primary' : 'secondary';
      button.textContent = label;
      button.setAttribute('aria-label', label + (person.nickname ? ' ' + person.nickname + ' 的请求，' : '请求，') + '核对码 ' + person.code);
      button.dataset.action = action;
      button.dataset.id = person.id;
      item.append(button);
    }
  } else {
    const role = document.createElement('span');
    role.textContent = showMemberIp.checked
      ? (person.ip.endsWith('.1') ? '房主' : '成员')
      : memberNumber(person.ip.split('.').pop());
    const limited = state.phase === 'hosting' ? restrictions(person) : [];
    if (limited.length) {
      role.textContent = showMemberIp.checked ? '受限' : role.textContent + ' · 受限';
      role.className = 'limited-member';
      role.title = limited.join('、');
    }
    const address = document.createElement('span');
    address.hidden = !showMemberIp.checked;
    address.className = 'member-ip';
    address.dir = 'ltr';
    address.textContent = person.ip;
    const line = document.createElement('span');
    line.className = 'member-route';
    updateRoute(line, person);
    identity.append(role, address);
    item.append(line);
    if (person.canSendFiles) {
      const send = document.createElement('button');
      send.className = 'plain send-to-peer';
      send.textContent = '传文件';
      send.setAttribute('aria-label', '给 ' + displayPeer(peerLabel(person)) + ' 传文件');
      send.onclick = () => openSender(person);
      item.append(send);
    } else {
      identity.title = state.memberFilesAllowed === false ? '房主已限制你的成员互传权限。' :
        state.memberFilesAllowed === true ? '该成员暂时无法与你互传文件。' : '房主和收发双方都需要支持传文件的版本。';
    }
  }
  if (!waiting) {
    const audio = document.createElement('button');
    const seat = Number(person.ip.split('.').pop());
    const name = person.nickname || memberNumber(String(seat));
    audio.className = 'talk-tool peer-more';
    audio.dataset.seat = seat;
    audio.setAttribute('aria-haspopup', 'dialog');
    const manage = state.phase === 'hosting';
    if (manage) audio.dataset.manage = 'true';
    audio.setAttribute('aria-label', name + ' 的' + (manage ? '成员权限与音量设置' : '音量与屏蔽设置'));
    audio.onclick = () => {
      setText('peer-error', '');
      roomTalk.preferences(seat, manage ? person.id : '');
      syncPeerPermissions();
    };
    item.append(audio);
  }
  return item;
}

const fileDialog = byId('file-dialog');
const fileInput = byId('file-input');
const folderInput = byId('folder-input');
const pickFolder = byId('pick-folder');
let selectedFile = null;
let folderScan = null;
let sendDialogSession = 0;
const pendingFiles = new Map();
const fileLimit = 200 * 1024 ** 3;
const fileBlockSize = 512 * 1024;
const resumeRecordsKey = 'bridge-room.file-resumes';
const resumeRecord = byId('resume-record');
const resumePeer = byId('resume-peer');
let resumeTask = null;
const activeFilePhases = ['offered', 'preparing', 'sending', 'receiving', 'verifying'];
const retryFilePhases = ['paused', 'rejected', 'failed'];
const resumeLifetime = 7 * 24 * 60 * 60 * 1000;

function resumeRecords() {
  try {
    return JSON.parse(localStorage.getItem(resumeRecordsKey) || '[]')
      .filter(record => Date.now() - record.updated < resumeLifetime);
  } catch { return []; }
}

function rememberProgress(records, jobs) {
  let changed = false;
  for (const record of records) {
    const job = jobs.find(candidate => candidate.id === record.id);
    if (job?.completed > 0 && job.completed !== record.completed) {
      record.completed = job.completed;
      record.updated = Date.now();
      changed = true;
    }
  }
  if (changed) {
    try { localStorage.setItem(resumeRecordsKey, JSON.stringify(records)); }
    catch { /* The session can continue with the existing record. */ }
  }
}

function storeResume(record) {
  const records = resumeRecords().filter(item => item.key !== record.key);
  localStorage.setItem(resumeRecordsKey, JSON.stringify([record, ...records].slice(0, 24)));
}

function forgetResume(id) {
  const records = resumeRecords();
  if (records.some(item => item.id === id)) {
    try { localStorage.setItem(resumeRecordsKey, JSON.stringify(records.filter(item => item.id !== id))); }
    catch { /* Storage may have been disabled after sending. */ }
  }
}

function hex(bytes) {
  return Array.from(new Uint8Array(bytes), value => value.toString(16).padStart(2, '0')).join('').toUpperCase();
}

async function fileFingerprint(file) {
  const chunks = new Uint8Array(Math.ceil(file.size / fileBlockSize) * 32);
  for (let offset = 0; offset < file.size; offset += fileBlockSize) {
    if (selectedFile !== file || !fileDialog.open) return null;
    if (offset % (fileBlockSize * 16) === 0)
      setText('file-selection', '正在核对文件内容 ' + Math.floor(offset * 100 / file.size) + '%');
    const bytes = await file.slice(offset, offset + fileBlockSize).arrayBuffer();
    chunks.set(new Uint8Array(await crypto.subtle.digest('SHA-256', bytes)), offset / fileBlockSize * 32);
  }
  return chunks;
}

function formatSize(bytes) {
  if (bytes < 1024) return bytes + ' B';
  const unit = Math.min(3, Math.floor(Math.log(bytes) / Math.log(1024)));
  return (bytes / 1024 ** unit).toFixed(1) + ' ' + ['B', 'KB', 'MB', 'GB'][unit];
}

function peerLabel(person) {
  return person.nickname ? person.nickname + '（' + person.ip + '）' : person.ip;
}

function memberNumber(number) {
  return number === '1' ? '房主' : '成员 ' + number;
}

// Keep the original peer label in resume records. Only change the rendered address.
function displayPeer(label) {
  if (showMemberIp.checked) return label;
  const match = /^(?:(.*)（)?10\.252\.\d+\.(\d+)）?$/u.exec(label);
  if (!match) return label;
  const role = memberNumber(match[2]);
  return match[1] ? match[1] + '（' + role + '）' : role;
}

function suggestedRecipient(record, peers) {
  const exact = peers.find(peer => peer.id === record.peerId);
  if (exact) return exact.id;
  // Older records stored the displayed nickname and IPv4 together.
  const nickname = record.nickname ?? record.peer.match(/^(.*)（[\d.]+）$/)?.[1];
  const matches = nickname ? peers.filter(peer => peer.nickname === nickname) : [];
  return matches.length === 1 ? matches[0].id : '';
}

function updateResumeTarget() {
  const peers = (state?.peers || []).filter(peer => peer.canResumeFiles && !peer.pending);
  const key = JSON.stringify(peers.map(peer => [peer.id, peerLabel(peer)]));
  if (resumePeer.dataset.options !== key) {
    const selected = resumePeer.value;
    const initial = !resumePeer.dataset.options;
    resumePeer.replaceChildren(new Option(peers.length ? '请选择原接收方' : '等待接收方进房', ''),
      ...peers.map(peer => new Option(displayPeer(peerLabel(peer)), peer.id)));
    resumePeer.value = peers.some(peer => peer.id === selected) ? selected :
      initial || !selected ? suggestedRecipient(resumeTask, peers) : '';
    resumePeer.dataset.options = key;
  }
  byId('pick-file').disabled = !resumePeer.value;
  pickFolder.disabled = !resumePeer.value || !!folderScan;
  byId('send-file').disabled = !!folderScan || !resumePeer.value || !originalSelected(selectedFile);
}

function originalSelected(file) {
  return !!file && file.size <= fileLimit && file.name === resumeTask.name && file.size === resumeTask.size &&
    !!file.folder === !!resumeTask.folder;
}

function openResume(record) {
  if (!online || pendingAction) return;
  resumeTask = record;
  resetSendSelection();
  byId('pick-file').hidden = !!record.folder;
  pickFolder.hidden = !record.folder;
  fileDialog.dataset.resume = 'true';
  byId('resume-choice').hidden = true;
  byId('resume-target').hidden = false;
  delete resumePeer.dataset.options;
  setText('file-title', '继续传输');
  setText('drop-file-hint', record.folder ? '可拖入原文件夹' : '可拖入原文件');
  const progress = record.completed ? ' · 上次确认 ' + formatSize(record.completed) : '';
  setText('send-to', record.name + '（' + formatSize(record.size) + '）');
  setText('file-hint', '上次发给 ' + displayPeer(record.peer) + progress + '。请重新选择原' + (record.folder ? '文件夹' : '文件') + '，接收方确认后继续。');
  setText('file-selection', '');
  setText('send-file', '继续传输');
  updateResumeTarget();
  fileDialog.showModal();
}

resumePeer.onchange = updateResumeTarget;

function openSender(person) {
  if (!online || pendingAction) return;
  resumeTask = null;
  resetSendSelection();
  byId('resume-target').hidden = true;
  byId('pick-file').hidden = false;
  byId('pick-file').disabled = false;
  pickFolder.hidden = false;
  pickFolder.disabled = false;
  setText('file-title', '发送文件');
  setText('drop-file-hint', '拖入一个文件或文件夹即可发送');
  setText('send-file', '发送');
  fileDialog.dataset.peer = person.id;
  fileDialog.dataset.resume = String(!!person.canResumeFiles);
  byId('resume-choice').hidden = true;
  resumeRecord.replaceChildren();
  setText('send-to', '发给 ' + displayPeer(peerLabel(person)));
  byId('send-file').disabled = true;
  setText('file-selection', '');
  setText('file-hint', '单个文件或文件夹最大 200 GB。文件夹接收完成后会自动还原目录。' +
    (person.canResumeFiles ? ' 中断后可重新选择原内容续传。' : ''));
  fileDialog.showModal();
}

function resetSendSelection() {
  sendDialogSession++;
  folderScan = null;
  fileDialog.classList.remove('file-drag-over');
  byId('cancel-send').disabled = false;
  selectedFile = null;
  fileInput.value = '';
  folderInput.value = '';
}

function showSendSelection(file) {
  selectedFile = file;
  byId('send-file').disabled = !file || file.size > fileLimit;
  setText('file-selection', file ? file.name + ' · ' + formatSize(file.size) : '');
  if (resumeTask) {
    if (file && !originalSelected(file)) setText('file-selection', '请重新选择原内容，名称和大小需要与上次一致。');
    updateResumeTarget();
  }
  if (file?.size > fileLimit) {
    byId('send-file').disabled = true;
    setText('file-selection', '传输总大小超过 200 GB，请重新选择。');
  }
  if (resumeTask) return;
  const records = file && fileDialog.dataset.resume === 'true' ? resumeRecords().filter(item =>
    item.name === file.name && item.size === file.size && !!item.folder === !!file.folder &&
    !state?.transfers?.some(job => job.id === item.id && activeFilePhases.includes(job.phase))) : [];
  resumeRecord.replaceChildren(new Option('从头发送', ''), ...records.map(item =>
    new Option('续传 · 上次发给 ' + displayPeer(item.peer), item.key)));
  byId('resume-choice').hidden = !records.length;
}

function selectFolderArchive(root, entries) {
  const autoUnpack = !resumeTask || resumeTask.autoUnpack === true;
  const archive = createFolderArchive(root, entries, autoUnpack);
  archive.folder = true;
  archive.autoUnpack = autoUnpack;
  showSendSelection(archive);
}

byId('pick-file').onclick = () => fileInput.click();
byId('cancel-send').onclick = () => fileDialog.close();
fileDialog.addEventListener('close', resetSendSelection);

fileInput.onchange = () => {
  const [file] = fileInput.files;
  fileInput.value = '';
  if (file) showSendSelection(file);
};

folderInput.onchange = () => {
  const entries = [...folderInput.files].map(file => ({ path: file.webkitRelativePath, file }));
  folderInput.value = '';
  if (!entries.length) return;
  try { selectFolderArchive(entries[0].path.split('/')[0], entries); }
  catch (error) {
    showSendSelection(null);
    setText('file-selection', error.message);
  }
};

pickFolder.onclick = async () => {
  const session = sendDialogSession;
  if (!window.showDirectoryPicker) {
    folderInput.click();
    return;
  }
  let handle;
  try {
    handle = await window.showDirectoryPicker({ mode: 'read' });
  } catch (error) {
    if (session !== sendDialogSession || !fileDialog.open) return;
    if (error.name === 'SecurityError' || error.name === 'NotSupportedError') folderInput.click();
    else if (error.name !== 'AbortError') {
      showSendSelection(null);
      setText('file-selection', error.message);
    }
    return;
  }
  if (session !== sendDialogSession || !fileDialog.open) return;
  await scanSendFolder(handle.name, async (entries, active) => {
    async function readDirectory(directory, prefix) {
      for await (const child of directory.values()) {
        if (!active()) return;
        const path = prefix + '/' + child.name;
        if (child.kind === 'directory') {
          entries.push({ path });
          await readDirectory(child, path);
        } else entries.push({ path, file: await child.getFile() });
      }
    }
    await readDirectory(handle, handle.name);
  });
};

async function scanSendFolder(name, readEntries) {
  const scan = {};
  folderScan = scan;
  pickFolder.disabled = true;
  byId('pick-file').disabled = true;
  byId('send-file').disabled = true;
  setText('file-selection', '正在读取文件夹…');
  const entries = [];
  const active = () => folderScan === scan && fileDialog.open;
  try {
    await readEntries(entries, active);
    if (!active()) return false;
    selectFolderArchive(name, entries);
    return true;
  } catch (error) {
    if (active()) {
      showSendSelection(null);
      setText('file-selection', error.message);
    }
    return false;
  } finally {
    if (folderScan === scan) {
      folderScan = null;
      pickFolder.disabled = false;
      byId('pick-file').disabled = false;
      if (resumeTask && fileDialog.open) updateResumeTarget();
    }
  }
}

function canDropFile(event) {
  if (!fileDialog.open || !online || pendingAction || folderScan || resumeRecord.disabled ||
      (resumeTask && !resumePeer.value)) return false;
  const bounds = fileDialog.getBoundingClientRect();
  return event.clientX >= bounds.left && event.clientX < bounds.right &&
    event.clientY >= bounds.top && event.clientY < bounds.bottom;
}

document.addEventListener('dragover', event => {
  if (!event.dataTransfer?.types.includes('Files')) return;
  event.preventDefault();
  const inside = canDropFile(event);
  event.dataTransfer.dropEffect = inside ? 'copy' : 'none';
  fileDialog.classList.toggle('file-drag-over', inside);
});

document.addEventListener('dragleave', event => {
  if (!event.relatedTarget) fileDialog.classList.remove('file-drag-over');
});

async function readDroppedFolder(root, entries, active) {
  async function readDirectory(directory, prefix) {
    const reader = directory.createReader();
    while (active()) {
      const children = await new Promise((resolve, reject) => reader.readEntries(resolve, reject));
      if (!children.length) break;
      for (const child of children) {
        if (!active()) return;
        const path = prefix + '/' + child.name;
        if (child.isDirectory) {
          entries.push({ path });
          await readDirectory(child, path);
        } else if (child.isFile) {
          const file = await new Promise((resolve, reject) => child.file(resolve, reject));
          entries.push({ path, file });
        }
      }
    }
  }
  await readDirectory(root, root.name);
}

document.addEventListener('drop', async event => {
  fileDialog.classList.remove('file-drag-over');
  const data = event.dataTransfer;
  if (!data?.types.includes('Files')) return;
  // Keep the browser from opening a dropped local file over the room page.
  event.preventDefault();
  if (!canDropFile(event)) return;
  const items = [...data.items].filter(item => item.kind === 'file');
  const files = [...data.files];
  if (Math.max(items.length, files.length) !== 1) {
    showSendSelection(null);
    setText('file-selection', '每次请拖入一个文件或文件夹。');
    return;
  }
  const session = sendDialogSession;
  const entry = items[0]?.webkitGetAsEntry?.();
  if (entry?.isDirectory) {
    if (!await scanSendFolder(entry.name, (entries, active) => readDroppedFolder(entry, entries, active))) return;
  } else {
    const file = items[0]?.getAsFile() || files[0];
    if (!file) {
      showSendSelection(null);
      setText('file-selection', '无法读取拖入的内容，请用选择按钮重试。');
      return;
    }
    showSendSelection(file);
  }
  if (session === sendDialogSession && fileDialog.open && !resumeTask && !byId('send-file').disabled) {
    byId('send-form').requestSubmit();
  }
});

byId('send-form').onsubmit = async event => {
  event.preventDefault();
  const file = selectedFile;
  if (!file || file.size > fileLimit || !online || pendingAction || folderScan || byId('send-file').disabled) return;
  const id = crypto.randomUUID().replaceAll('-', '');
  const peerId = resumeTask ? resumePeer.value : fileDialog.dataset.peer;
  const fields = { id, peerId, fileName: file.name, size: file.size };
  let chunks;
  if (fileDialog.dataset.resume === 'true' && !demoRequest) {
    const previous = resumeTask || resumeRecords().find(item => item.key === resumeRecord.value);
    const recipient = state.peers.find(person => person.id === peerId && person.canResumeFiles);
    if (!recipient || (resumeTask && !originalSelected(file))) return;
    byId('send-file').disabled = true;
    byId('pick-file').disabled = true;
    pickFolder.disabled = true;
    resumeRecord.disabled = true;
    resumePeer.disabled = true;
    setText('file-selection', '正在核对文件内容…');
    try {
      chunks = await fileFingerprint(file);
      if (!chunks || !fileDialog.open || selectedFile !== file) return;
      const fingerprint = hex(await crypto.subtle.digest('SHA-256', chunks));
      if (!fileDialog.open || selectedFile !== file) return;
      if (previous && previous.fingerprint !== fingerprint)
        throw new Error('文件内容与上次不同，请选择原来的文件。');
      const key = previous?.key || hex(crypto.getRandomValues(new Uint8Array(32)));
      if (!state.peers.some(person => person.id === peerId && person.canResumeFiles)) {
        throw new Error('接收方已离开房间。');
      }
      storeResume({ key, fingerprint, id, name: file.name, size: file.size, folder: !!file.folder,
        autoUnpack: !!file.autoUnpack, updated: Date.now(),
        peer: peerLabel(recipient), nickname: recipient.nickname, peerId, completed: previous?.completed });
      Object.assign(fields, { resumeKey: key, fingerprint });
    } catch (error) {
      setText('file-selection', error.message || '无法读取文件或保存续传记录。');
      return;
    } finally {
      byId('send-file').disabled = false;
      byId('pick-file').disabled = false;
      pickFolder.disabled = false;
      resumeRecord.disabled = false;
      resumePeer.disabled = false;
      if (resumeTask && fileDialog.open) updateResumeTarget();
    }
  }
  if (!online || pendingAction || !fileDialog.open) return;
  fileDialog.close();
  resetSendSelection();
  if (!demoRequest) pendingFiles.set(id, { file, chunks, controller: new AbortController(), started: false });
  if (demoRequest && resumeTask) fields.priorId = resumeTask.id;
  await act('offerFile', fields);
  if (state?.transfers?.some(job => job.id === id)) roomTalk.showView('files');
  else pendingFiles.delete(id);
};

window.addEventListener('pagehide', () => {
  // A selected file cannot be recovered by a new page after a refresh.
  for (const [id, entry] of pendingFiles) {
    entry.controller.abort();
    void fetch('/api/action', {
      method: 'POST', keepalive: true,
      headers: { 'X-Bridge-Token': token, 'Content-Type': 'application/json' },
      body: JSON.stringify({ action: entry.chunks ? 'pauseFile' : 'cancelFile', id })
    }).catch(() => {});
  }
});

async function uploadFile(job, entry) {
  const { id, completed } = job;
  const { file, controller, chunks } = entry;
  try {
    if (chunks) {
      const prefix = hex(await crypto.subtle.digest('SHA-256', chunks.subarray(0, completed / fileBlockSize * 32)));
      if (controller.signal.aborted) return;
      if (prefix !== job.prefix) {
        await request({ action: 'resetCheckpoint', id });
        toast('已接收部分校验失败。再次选择续传时将从头开始。');
        return;
      }
    }
    for (let offset = completed; offset < file.size; offset += fileBlockSize) {
      const response = await fetch('/api/file?id=' + id + '&offset=' + offset, {
        method: 'POST', headers: { 'X-Bridge-Token': token }, signal: controller.signal,
        body: file.slice(offset, offset + fileBlockSize)
      });
      if (!response.ok) throw new Error((await response.json()).error);
    }
  } catch (error) {
    if (!controller.signal.aborted) {
      try { await request({ action: chunks ? 'pauseFile' : 'cancelFile', id }); } catch { /* The room may already have closed. */ }
      toast(error.message === 'Failed to fetch' ? '文件读取或传输中断，请重新选择原文件。' : error.message);
    }
  } finally {
    pendingFiles.delete(id);
  }
}

const filePathLabels = { direct: '点对点直连', relay: '房主转发', host: '与房主连接' };

const memberFileSpeedSamples = new WeakMap();

function memberFileSpeed(item, job, now) {
  if (job.phase !== 'sending' && job.phase !== 'receiving') {
    memberFileSpeedSamples.delete(item);
    return '';
  }
  if (demoRequest) return formatSize(job.demoBytesPerSecond) + '/s';
  let sample = memberFileSpeedSamples.get(item);
  if (!sample || job.completed < sample.completed) {
    sample = { completed: job.completed, at: now, rate: null };
    memberFileSpeedSamples.set(item, sample);
  } else if (now - sample.at >= 1000) {
    sample.rate = Math.round((job.completed - sample.completed) * 1000 / (now - sample.at));
    sample.completed = job.completed;
    sample.at = now;
  }
  return sample.rate === null ? '测速中' : formatSize(sample.rate) + '/s';
}

function updateMemberFiles(data) {
  const hosting = data.phase === 'hosting';
  const tasks = hosting ? data.memberFileTasks || [] : [];
  byId('member-transfers').hidden = !hosting;
  byId('member-transfer-empty').hidden = tasks.length > 0;
  const list = byId('member-file-list');
  const now = performance.now();
  const keys = new Set(tasks.map(job => [job.senderId, job.receiverId, job.id].join('/')));
  for (const item of [...list.children]) {
    if (!keys.has(item.dataset.key)) item.remove();
  }
  for (const job of tasks) {
    const key = [job.senderId, job.receiverId, job.id].join('/');
    let item = [...list.children].find(node => node.dataset.key === key);
    if (!item) {
      item = byId('file-item').content.firstElementChild.cloneNode(true);
      item.dataset.key = key;
      const peer = item.querySelector('.file-peer');
      for (const name of [job.sender, job.receiver]) {
        const label = document.createElement('bdi');
        label.textContent = name;
        if (peer.childElementCount) peer.append(' → ');
        peer.append(label);
      }
      peer.title = job.sender + ' → ' + job.receiver;
      const speed = document.createElement('span');
      speed.className = 'file-speed';
      speed.title = '每秒传输速度';
      peer.append(speed);
      item.querySelector('.file-name').title = job.fileName;
      const button = document.createElement('button');
      button.type = 'button';
      button.className = 'secondary';
      button.textContent = '停止传输';
      button.setAttribute('aria-label', '停止传输 ' + job.fileName);
      Object.assign(button.dataset, {
        action: 'stopMemberFile', id: job.id, senderId: job.senderId, receiverId: job.receiverId
      });
      item.querySelector('.file-actions').append(button);
      list.append(item);
    }
    const update = (selector, value) => {
      const node = item.querySelector(selector);
      if (node.textContent !== value) node.textContent = value;
    };
    update('.file-name', job.fileName);
    const speed = memberFileSpeed(item, job, now);
    item.querySelector('.file-speed').hidden = !speed;
    update('.file-speed', speed);
    const waiting = job.phase === 'offered';
    const progress = item.querySelector('progress');
    progress.hidden = waiting;
    const percent = job.size ? Math.floor(job.completed * 100 / job.size) : 0;
    progress.value = percent;
    update('.file-state', waiting ? '等待接收 · ' + formatSize(job.size) :
      (job.phase === 'verifying' ? '正在校验 · ' : '') + percent + '% · ' +
      formatSize(job.completed) + ' / ' + formatSize(job.size));
    const route = item.querySelector('.file-route');
    route.hidden = !job.path;
    route.dataset.path = job.path || '';
    update('.file-route', filePathLabels[job.path] || '');
  }
  return tasks.length;
}

function updateFiles(data) {
  const managedCount = updateMemberFiles(data);
  const jobs = data.transfers || [];
  const inRoom = ['hosting', 'joined'].includes(data.phase);
  if (fileDialog.open) {
    if (!inRoom || (!resumeTask && !data.peers?.some(p => p.canSendFiles && p.id === fileDialog.dataset.peer))) {
      fileDialog.close();
      toast('文件传输窗口已关闭，请确认对方仍在房间。');
    } else if (resumeTask && !resumePeer.disabled) updateResumeTarget();
  }
  for (const [id, entry] of pendingFiles) {
    const job = jobs.find(item => item.id === id);
    if (job?.phase === 'sending' && !entry.started) {
      entry.started = true;
      void uploadFile(job, entry);
    } else if (!job || !['offered', 'sending', 'verifying'].includes(job.phase)) {
      entry.controller.abort();
      pendingFiles.delete(id);
    }
  }

  for (const job of jobs) {
    if (job.resumable && !job.incoming && ['done', 'cancelled'].includes(job.phase)) forgetResume(job.id);
  }
  const records = demoRequest ? data.demoResume || [] : inRoom ? resumeRecords() : [];
  if (!demoRequest && inRoom) rememberProgress(records, jobs);
  const tasks = jobs.filter(job => !job.resumable || job.incoming || !retryFilePhases.includes(job.phase));
  for (const record of records) {
    const current = jobs.find(job => job.id === record.id);
    if (current && !retryFilePhases.includes(current.phase)) continue;
    tasks.push({ ...current, id: record.id, incoming: false, phase: 'paused', fileName: record.name,
      peer: record.peer, size: record.size, completed: record.completed || 0, resume: record });
  }
  byId('transfers').hidden = !tasks.length;
  byId('transfer-title').hidden = data.phase !== 'hosting';
  document.querySelector('.file-guide').hidden = managedCount > 0 || tasks.length > 0;
  byId('file-empty').hidden = data.phase === 'hosting' || !!tasks.length;
  setText('file-empty-hint', !data.peers?.some(person => !person.pending && person.canSendFiles) ? '等待可接收文件的朋友加入房间。' :
    '收发文件和续传任务都会显示在这里。');
  const count = managedCount + tasks.filter(job => activeFilePhases.includes(job.phase) || job.phase === 'paused').length;
  setText('file-count', String(count));
  byId('file-count').hidden = !count;
  const list = byId('file-list');
  for (const item of [...list.children]) {
    if (!tasks.some(job => job.id === item.dataset.id)) item.remove();
  }
  for (const job of [...tasks].reverse()) {
    let item = [...list.children].find(node => node.dataset.id === job.id);
    if (!item) {
      item = byId('file-item').content.firstElementChild.cloneNode(true);
      item.dataset.id = job.id;
      list.prepend(item);
      list.scrollTop = 0;
    }
    const peer = item.querySelector('.file-peer');
    const label = (job.incoming ? '来自 ' : '发给 ') + displayPeer(job.peer);
    if (peer.textContent !== label) {
      peer.textContent = label;
      peer.title = label;
    }
    if (item.dataset.phase !== job.phase) {
      item.dataset.phase = job.phase;
      const name = item.querySelector('.file-name');
      name.textContent = job.fileName;
      name.title = job.fileName;
      const actions = item.querySelector('.file-actions');
      actions.replaceChildren();
      function button(action, label, style = 'plain') {
        const node = document.createElement('button');
        node.dataset.action = action;
        node.dataset.id = job.id;
        node.className = style;
        node.textContent = label;
        node.setAttribute('aria-label', label + ' ' + job.fileName);
        actions.append(node);
      }
      if (job.resume) {
        const resume = document.createElement('button');
        resume.className = 'primary';
        resume.dataset.resumeTask = '';
        resume.textContent = '继续传输';
        resume.setAttribute('aria-label', '继续传输 ' + job.fileName);
        resume.onclick = () => openResume(job.resume);
        actions.append(resume);
        const remove = document.createElement('button');
        remove.className = 'plain';
        remove.textContent = '移除';
        remove.setAttribute('aria-label', '移除续传记录 ' + job.fileName);
        remove.onclick = () => {
          if (demoRequest) state.demoResume = [];
          else forgetResume(job.id);
          updateFiles(state);
        };
        actions.append(remove);
      } else if (job.phase === 'offered' && job.incoming) {
        button('rejectFile', '拒绝', 'secondary');
        button('acceptFile', '接收', 'primary');
      } else if (['offered', 'preparing', 'sending', 'receiving'].includes(job.phase)) {
        if (job.resumable && job.phase !== 'offered') button('pauseFile', '暂停');
        if (job.phase !== 'preparing') button('cancelFile', '取消');
      } else if (job.phase !== 'verifying') {
        if (job.incoming && job.phase === 'done' && !demoRequest) button('showFileFolder', '打开文件夹');
        button('dismissFile', '移除');
      }
    }
    const progress = item.querySelector('progress');
    progress.hidden = !['sending', 'receiving', 'paused'].includes(job.phase);
    item.dataset.phase = job.phase;
    const percent = job.size ? Math.floor(job.completed * 100 / job.size) : 100;
    progress.value = percent;
    const route = item.querySelector('.file-route');
    const pathLabel = filePathLabels[job.path];
    route.hidden = !pathLabel || !['sending', 'receiving', 'verifying', 'done'].includes(job.phase);
    if (pathLabel && route.dataset.path !== job.path) {
      route.dataset.path = job.path;
      route.textContent = pathLabel;
    }
    const descriptions = {
      offered: job.incoming ? '接收后保存到 ' + inboxLabel(job) : '等待对方接收',
      sending: '发送中 ' + percent + '%', receiving: '接收中 ' + percent + '%',
      preparing: '正在核对已接收的数据',
      paused: job.incoming ? (job.message || '传输暂停。') + ' 等待对方重新发起。' :
        (job.message || '') + (job.completed ? '已暂停 · ' + percent + '% · 已确认 ' + formatSize(job.completed) : '等待续传'),
      verifying: job.message || '正在校验文件', rejected: job.incoming ? '已拒绝' : job.message || '对方已拒绝',
      cancelled: job.message || '已取消', failed: job.message || '传输失败',
      done: job.incoming ? '已保存到 ' + job.message + (job.unpackWarning ? ' · ' + job.unpackWarning : '') : '对方已收到'
    };
    let text = descriptions[job.phase];
    if (demoRequest) {
      if (job.phase === 'done') text = job.incoming ? '已接收' : '已发送';
    }
    if (job.phase === 'sending' || job.phase === 'receiving') {
      text += ' · ' + formatSize(job.completed) + ' / ' + formatSize(job.size);
    } else {
      text = formatSize(job.size) + ' · ' + text;
    }
    const status = item.querySelector('.file-state');
    if (status.textContent !== text) {
      status.textContent = text;
      status.title = text;
    }
  }
}

const settings = byId('room-settings');
const showAddress = byId('show-address');
const showMemberIp = byId('show-member-ip');

const peerDialog = byId('friend-audio');
const fileControls = [...byId('file-options').querySelectorAll('input[type=checkbox], select')];
const locationSelect = byId('receive-location');
const customPath = byId('custom-path');
const folderControls = byId('custom-folder').querySelectorAll('input, button');
let editingFolder = false;
let pickingFolder = false;
const permissions = [
  ['Text', '禁止发言', '仅可查看'],
  ['Voice', '禁止语音', '不可加入'],
  ['Files', '禁止成员互传', '仅限房主']
].map(([kind, restriction, blocked]) => {
  const key = kind.toLowerCase();
  return { kind, restriction, blocked, roomKey: 'member' + kind + 'Allowed', peerKey: key + 'Allowed',
    group: byId('allow-member-' + key), personal: byId('allow-peer-' + key),
    scope: byId('peer-' + key + '-scope'), status: byId('member-' + key + '-status') };
});

function restrictions(peer) {
  return permissions.filter(p => peer[p.peerKey] === false).map(p => p.restriction);
}

function selectSettingsTab(selected) {
  const container = selected.closest('#room-settings, #friend-audio');
  for (const tab of selected.parentElement.querySelectorAll('[role="tab"]')) {
    tab.setAttribute('aria-selected', String(tab === selected));
    tab.tabIndex = tab === selected ? 0 : -1;
    byId(tab.getAttribute('aria-controls')).hidden = tab !== selected;
  }
  if (container === peerDialog) {
    byId('reset-peer-permissions').hidden = byId('peer-permissions').hidden;
    byId('friend-reset').hidden = byId('peer-local').hidden;
  }
  container.scrollTop = 0;
}

for (const tabs of document.querySelectorAll('.settings-tabs')) {
  const items = [...tabs.querySelectorAll('[role="tab"]')];
  for (const tab of items) {
    tab.addEventListener('click', () => selectSettingsTab(tab));
    tab.addEventListener('keydown', event => {
      if (!['ArrowLeft', 'ArrowRight', 'Home', 'End'].includes(event.key)) return;
      event.preventDefault();
      const next = event.key === 'Home' ? items[0] : event.key === 'End' ? items.at(-1) :
        items.at((items.indexOf(tab) + (event.key === 'ArrowLeft' ? -1 : 1)) % items.length);
      selectSettingsTab(next);
      next.focus();
    });
  }
}

function inboxLocation(options) {
  return options.location || (options.saveToDesktop ? 'desktop' : 'documents');
}

function inboxLabel(options) {
  const location = inboxLocation(options);
  if (location === 'custom') return options.customPath;
  const names = { documents: '文档', desktop: '桌面', downloads: '下载' };
  return names[location] + ' / BridgeRoom 收到的文件';
}

function renderFileSettings(options) {
  byId('file-options').hidden = !options;
  if (!options) return;
  byId('accept-files').checked = options.acceptIncoming;
  for (const [id, value] of [
    ['receive-limit', String(options.maxReceiveMb)],
    ['receive-location', editingFolder ? 'custom' : inboxLocation(options)],
    ['send-route', options.relayOnly ? 'relay' : 'auto']
  ]) {
    if (byId(id).value !== value) byId(id).value = value;
  }
  byId('folder-preview').hidden = editingFolder;
  byId('edit-folder').hidden = inboxLocation(options) !== 'custom';
  setText('receive-hint', options.acceptIncoming ? '每次接收都需要你确认，超出上限会自动拒绝。' : '新请求会自动拒绝，已有任务不受影响。');
  byId('custom-folder').hidden = !editingFolder;
  byId('browse-folder').hidden = !!demoRequest;
  if (!editingFolder && customPath.value !== (options.customPath || '')) customPath.value = options.customPath || '';
  const path = inboxLabel(options);
  setText('receive-path', path);
  byId('open-receive-folder').title = demoRequest ? path : '打开文件夹 · ' + path;
  setText('route-hint', state.memberFilesAllowed === false ? '恢复成员互传后可调整发送方式。' : options.relayOnly ? '跳过直连，文件由房主转发。' :
    '直连失败时由房主转发。');
}

function saveFileSettings(location = inboxLocation(state.fileSettings), path = state.fileSettings.customPath) {
  setText('settings-error', '');
  return act('setFileSettings', { fileSettings: {
    acceptIncoming: byId('accept-files').checked,
    maxReceiveMb: Number(byId('receive-limit').value),
    location, customPath: path || null,
    relayOnly: byId('send-route').value === 'relay'
  } });
}

function folderError(message) {
  setText('folder-error', message);
  customPath.setAttribute('aria-invalid', String(!!message));
}

function editFolder(editing) {
  editingFolder = editing;
  setText('settings-error', '');
  folderError('');
  renderFileSettings(state.fileSettings);
  if (editing) {
    customPath.focus();
    customPath.select();
  } else {
    locationSelect.focus({ preventScroll: true });
  }
}

for (const input of fileControls) {
  input.addEventListener('change', () => {
    if (input !== locationSelect) return void saveFileSettings();
    if (input.value === 'custom') return editFolder(true);
    editingFolder = false;
    folderError('');
    void saveFileSettings(input.value);
  });
}
byId('edit-folder').onclick = () => editFolder(true);
byId('cancel-folder').onclick = () => editFolder(false);
customPath.addEventListener('input', () => folderError(''));
customPath.addEventListener('keydown', event => {
  if (event.isComposing) return;
  if (event.key === 'Escape' || event.key === 'Enter') {
    event.preventDefault();
    byId(event.key === 'Escape' ? 'cancel-folder' : 'apply-folder').click();
  }
});
byId('browse-folder').onclick = async () => {
  const before = state;
  pickingFolder = true;
  controls();
  setText('settings-error', '');
  try {
    const { folder } = await request({ action: 'pickReceiveFolder' });
    if (folder && sameRoom(before, state)) {
      customPath.value = folder;
      folderError('');
    }
  } catch (error) {
    folderError(error.message || '无法选择文件夹，请手动输入路径。');
  } finally {
    pickingFolder = false;
    controls();
  }
};
byId('apply-folder').onclick = async () => {
  const path = customPath.value.trim().replace(/^"(.+)"$/, '$1');
  if (!/^(?:[a-z]:[\\/]|\\\\[^\\/?*.]+[^\\/]*\\[^\\/]+)/i.test(path) || /[<>"|?*]/.test(path)) {
    folderError('请输入完整的文件夹路径，例如 D:\\联机文件。');
    customPath.focus();
    return;
  }
  folderError('');
  await saveFileSettings('custom', path);
  if (editingFolder && !byId('folder-error').textContent &&
      state?.fileSettings?.location === 'custom' && state.fileSettings.customPath === path) {
    editFolder(false);
    toast(demoRequest ? '已保存模拟路径' : '已更新接收文件夹');
  }
};
byId('open-receive-folder').addEventListener('click', () => {
  setText('settings-error', '');
  void act('openReceiveFolder');
});

byId('details').addEventListener('click', () => {
  setText('settings-error', '');
  settings.scrollTop = 0;
});

function changePeerPermission(action) {
  const peerId = peerDialog.dataset.peerId;
  if (!peerDialog.open || !peerId || state.phase !== 'hosting') return;
  setText('peer-error', '');
  void act(action, { peerId });
}

for (const { group, personal, kind } of permissions) {
  group.addEventListener('change', () => {
    setText('settings-error', '');
    void act((group.checked ? 'allowMember' : 'blockMember') + kind);
  });
  personal.addEventListener('change', () => {
    changePeerPermission((personal.checked ? 'allowPeer' : 'blockPeer') + kind);
  });
}
byId('reset-peer-permissions').onclick = () => changePeerPermission('resetPeerPermissions');

byId('accept-requests').addEventListener('change', event => {
  setText('settings-error', '');
  void act(event.target.checked ? 'resumeRequests' : 'pauseRequests');
});

for (const input of [showAddress, showMemberIp]) {
  const key = 'bridge-room.' + input.id;
  try { input.checked = localStorage.getItem(key) !== 'false'; }
  catch { /* Display settings still work for this window. */ }
  input.addEventListener('change', () => {
    try { localStorage.setItem(key, String(input.checked)); }
    catch { setText('display-note', '无法保存显示设置，本次仍然生效。'); }
    if (input === showMemberIp) updateFiles(state);
    renderRoom(state);
    controls();
  });
}

function renderMembers(data) {
  // Changing RTT must not clear a selection, scroll position or keyboard focus.
  const key = JSON.stringify([data.phase, data.ip, data.peers.map(({route, latencyMs, ...p}) => p), showMemberIp.checked]);
  if (key === lastMembers) {
    const peers = data.peers.filter(p => !p.pending);
    byId('peers').querySelectorAll('.member-route').forEach((line, i) => updateRoute(line, peers[i]));
    return;
  }
  lastMembers = key;
  const pending = data.peers.filter(person => person.pending);
  const active = data.peers.filter(person => !person.pending);
  byId('requests').hidden = data.phase !== 'hosting' || !pending.length;
  byId('pending').replaceChildren(...pending.map(person => makeMember(person, true)));
  byId('peers').replaceChildren(...active.map(person => makeMember(person, false)));
  byId('empty').hidden = active.length > 0;
  setText('member-title', '在线好友 · ' + active.length);
  setText('request-count', String(pending.length));
  byId('request-count').hidden = byId('requests').hidden;
}

function syncPeerPermissions() {
  if (!peerDialog.open || !peerDialog.dataset.peerId) return;
  // Bind the dialog to the approved connection. A new occupant can reuse the same IP.
  const person = state?.peers?.find(p => !p.pending && p.id === peerDialog.dataset.peerId);
  if (!person || state.phase !== 'hosting') {
    peerDialog.close();
    return;
  }
  const supported = permissions.every(p => typeof person[p.peerKey] === 'boolean');
  const locked = !supported || !online || !!pendingAction;
  for (const { roomKey, peerKey, personal, scope } of permissions) {
    personal.disabled = locked;
    if (!pendingAction) personal.checked = person[peerKey] === true;
    scope.hidden = state[roomKey] !== false;
  }
  byId('reset-peer-permissions').disabled = locked || !restrictions(person).length;
  setText('peer-scope', !supported ? '请更新房主的联机服务以单独管理成员权限。' :
    permissions.some(p => state[p.roomKey] === false) ? '全员关闭的功能，重新开放后按这里的设置生效。' :
      '仅对该成员本次入房生效，离开后重置。');
}

function renderPermissions(data) {
  const hosting = data.phase === 'hosting';
  for (const section of settings.querySelectorAll('.room-permissions')) {
    const title = section.querySelector('h3');
    const scope = section.querySelector('.permission-heading span');
    setText(title.id, hosting ? '全员权限' : '我的权限');
    if (hosting) {
      const rules = permissions.filter(p => section.contains(p.group));
      const count = data.peers.filter(peer =>
        !peer.pending && rules.some(rule => peer[rule.peerKey] === false)).length;
      setText(scope.id, count ? '已单独限制 ' + count + ' 人' : '仅本次开房生效');
    } else {
      setText(scope.id, '由房主设置');
    }
  }
  for (const { group, status, roomKey, blocked } of permissions) {
    const value = data[roomKey];
    const available = typeof value === 'boolean';
    group.hidden = !hosting || !available;
    group.checked = value === true;
    status.hidden = !group.hidden;
    setText(status.id, !available ? '暂不可用' : value ? '允许' : blocked);
    status.classList.toggle('restricted', !value);
  }
}

function renderRoom(data) {
  const hosting = data.phase === 'hosting';
  setText('room-title', hosting ? '我的房间' : '朋友的房间');
  setText('role', data.nickname || (hosting ? '我是房主' : '我是成员'));
  byId('role').title = data.nickname || byId('role').textContent;
  setText('profile-role', hosting ? '房主' : '成员');
  byId('profile-role').hidden = !data.nickname;
  byId('switch-role').hidden = hosting;
  const paused = hosting && data.acceptingRequests === false;
  byId('request-setting').hidden = !hosting || typeof data.acceptingRequests !== 'boolean';
  byId('accept-requests').checked = data.acceptingRequests === true;
  renderFileSettings(data.fileSettings);
  renderPermissions(data);
  setText('my-role', hosting ? '房主' : '成员');
  setText('host-address', showAddress.checked ? data.address : '地址已隐藏');
  byId('copy').hidden = !hosting;
  const others = data.peers.filter(person => !person.pending).length;
  setText('online-count', (others + 1) + ' 人在线（含我）');
  const play = hosting ? '在游戏里创建局域网对局，让朋友从列表加入。' : '打开游戏，在局域网列表里加入朋友的对局。';
  const hostHint = paused ? '已暂停接收新申请，可在「房间设置」中重新开启。' :
    others ? play : '把地址发给朋友，收到申请后核对六位码。';
  setText('empty', paused ? '暂无其他成员' : '等待朋友加入');
  setText('share-hint', hosting ? hostHint : play);
  setText('ip', data.ip);
  setText('sent', numberFormat.format(data.sent));
  setText('received', numberFormat.format(data.received));
  setText('direct-sent', formatSize(data.directSent || 0));
  setText('direct-received', formatSize(data.directReceived || 0));
  setText('stop', hosting ? '解散房间' : '离开房间');
  renderMembers(data);
  showPanel('room');
}

function sameRoom(left, right) {
  return left.phase === right.phase && left.ip === right.ip && left.address === right.address;
}

const accessDialog = byId('access-dialog');
let accessError = '';
function displayAccess(mode, message = '') {
  accessDialog.dataset.result = mode;
  setText('access-title', mode === 'failed' ? '房主公网测试未通过' : '房主公网测试');
  const missing = !state?.address && mode === 'failed';
  const udp = state?.diagnostics?.udp;
  const note = missing ? '请检查网络和路由器是否已启用 IPv6。'
    : udp && udp !== '可绑定' ? '请检查 UDP 端口占用或系统限制，游戏直连可能受影响。'
    : '';
  const phoneTimeout = mode === 'failed' && message.startsWith('未收到手机确认');
  const timeoutHint = '如果手机的 IPv6 可用，\n可能是路由器或 Windows 防火墙\n拦截了入站连接。';
  setText('access-note', phoneTimeout ? timeoutHint : note);
  setText('access-result', phoneTimeout ? '' : message);
  setText('access-dismiss', mode === 'waiting' ? '取消测试' : '关闭');
  byId('access-help').hidden = byId('access-retry').hidden = mode !== 'failed';
  if (!accessDialog.open) accessDialog.showModal();
}

function closeAccess() {
  if (pendingAction) return;
  if (accessDialog.dataset.result === 'waiting' && online) {
    void act('stop');
    return;
  }
  accessDialog.close();
}

accessDialog.addEventListener('cancel', event => {
  event.preventDefault();
  closeAccess();
});
byId('access-close').onclick = byId('access-dismiss').onclick = closeAccess;
byId('access-retry').onclick = () => act('testAccess');

let drawnCheck = '';
function showPhoneCheck(check) {
  const panel = byId('phone-check');
  const qr = byId('phone-qr');
  const link = byId('check-url');
  panel.hidden = !check;
  if (!check) {
    if (drawnCheck) {
      drawnCheck = link.value = '';
      link.hidden = true;
      qr.width = 0;
    }
    return;
  }

  const left = Math.max(0, Math.ceil((check.expiresAt - Date.now()) / 1000));
  setText('check-time', left ? '剩余 ' + Math.floor(left / 60) + ':' + String(left % 60).padStart(2, '0') : '验证已到期');
  const simulated = !check.url;
  byId('phone-demo').hidden = !simulated;
  byId('demo-confirm').disabled = !left;
  byId('copy-check').hidden = qr.hidden = simulated || !left;
  if (!left) link.hidden = true;
  if (simulated || !left || drawnCheck === check.url) return;
  link.hidden = true;
  link.value = check.url;
  const scale = 4;
  qr.width = qr.height = scale * check.modules.length;
  const ctx = qr.getContext('2d');
  ctx.fillStyle = '#fff';
  ctx.fillRect(0, 0, qr.width, qr.height);
  ctx.fillStyle = '#111223';
  check.modules.forEach((row, y) => {
    for (let x = 0; x < row.length; x++) {
      if (row[x] === '1') ctx.fillRect(x * scale, y * scale, scale, scale);
    }
  });
  drawnCheck = check.url;
}

byId('copy-check').addEventListener('click', async () => {
  const url = state?.verification?.url;
  if (!url || state.verification.expiresAt <= Date.now()) return;
  try {
    await navigator.clipboard.writeText(url);
    setText('copy-status', '验证链接已复制，仅供自己的手机使用。');
  } catch {
    if (state?.verification?.url !== url) return;
    const link = byId('check-url');
    link.hidden = false;
    link.select();
    setText('copy-status', '请按 Ctrl + C 复制验证链接。');
  }
});

function render(data) {
  if (!state || !sameRoom(state, data)) {
    editingFolder = false;
    folderError('');
    if (data.phase === 'joined') rememberRoom(data);
    roomTalk.close();
    if (changeDialog.open) changeDialog.close();
    setText('settings-error', '');
    selectSettingsTab(byId('general-tab'));
  }
  if (state?.phase !== data.phase) {
    setError('');
    setAddressError('');
    clearTimeout(feedbackTimer);
    setText('feedback', '');
    window.scrollTo(0, 0);
  }
  const joinFailed = data.phase === 'error' && (pendingAction === 'join' || ['joining', 'waiting'].includes(state?.phase));
  if (!state || data.phase === 'checking') joinDialog.close();
  const maintenanceFinished = state?.phase === 'maintenance' && data.phase === 'idle';
  state = data;
  if (maintenanceFinished && data.message) toast(data.message);
  showPhoneCheck(data.phase === 'checking' ? data.verification : null);
  updateFiles(data);
  byId('demo-accept').hidden = !demoRequest || data.phase !== 'waiting';
  setOnline(true);
  if (data.phase !== 'error') accessError = '';
  if (data.phase === 'checking' || (data.phase === 'starting' && accessDialog.open)) {
    showPanel('home');
    displayAccess('waiting', data.phase === 'starting' ? permissionHint : '');
  } else if (data.phase === 'idle' || data.phase === 'error') {
    showPanel('home');
    byId('ipv6-status').hidden = byId('join-ipv6').hidden = !!data.address;
    if (accessDialog.open && accessDialog.dataset.result === 'waiting') {
      if (data.phase === 'error') {
        accessError = data.message;
        displayAccess('failed', data.message || '公网测试失败，请重试。');
      } else if (data.message) displayAccess('passed', data.message);
      else accessDialog.close();
    }
    if (joinFailed) {
      openJoinDialog(data.message || '加入失败，请检查房间地址后重试。');
    } else if (data.phase === 'error' && !accessDialog.open && !joinDialog.open && data.message !== accessError) {
      setError(data.message || '联机失败，请检查网络后重试。');
    }
  } else if (data.phase === 'hosting' || data.phase === 'joined') {
    if (accessDialog.open) accessDialog.close();
    renderRoom(data);
    roomTalk.open(data, token, !!demoRequest);
  } else {
    showPanel('progress');
    byId('cancel').hidden = data.phase === 'maintenance';
    byId('verify').hidden = data.phase !== 'waiting';
    setText('code', data.code || '');
    setText('step', steps[data.phase] || '正在连接');
    setText('detail', data.message || (data.phase === 'starting' ? permissionHint : ''));
  }
  controls();
}

const demoRecentRooms = [
  { address: '[2001:db8:21:7::8]:52631', host: '小麦' },
  { address: '[2001:db8:21:7::12]:41891', host: '阿岚' },
  { address: '[2001:db8:21:7::24]:41891', host: '桃子' }
].map((room, index) => ({ ...room, joined: Date.now() - index * 86400000 }));

// The preview uses the same renderer and actions, but never contacts the room API in demo mode.
function setupDemo() {
  const own = '2001:db8:21:7::1';
  const friend = demoRecentRooms[0].address;
  const ip = number => '10.252.56.' + number;
  const scene = byId('scene');
  const sceneOptions = [...scene.options];
  const roleButtons = [...byId('demo-role').querySelectorAll('button')];
  let previewRole;

  function selectScene(value) {
    const option = sceneOptions.find(item => item.value === value);
    const role = option?.dataset.role || previewRole || 'host';
    if (role !== previewRole) {
      previewRole = role;
      scene.replaceChildren(...sceneOptions.filter(item => !item.dataset.role || item.dataset.role === role));
      for (const button of roleButtons) {
        button.setAttribute('aria-pressed', String(button.dataset.demoRole === role));
      }
    }
    scene.value = value;
  }
  const demoNames = ['小麦', '阿岚', '南风', '桃子'];
  const demoFilesKey = 'bridge-room.demo.file-settings';
  let fileSettings = { acceptIncoming: true, maxReceiveMb: 204800, relayOnly: false, saveToDesktop: false };
  try { Object.assign(fileSettings, JSON.parse(localStorage.getItem(demoFilesKey))); }
  catch { /* Start with defaults when saved demo preferences are unavailable. */ }
  let room;
  const group = {}, perPeer = new Map();
  const defaults = { textAllowed: true, voiceAllowed: true, filesAllowed: true };
  function demoMember(id, nickname) {
    const hosting = room.phase === 'hosting';
    const individual = perPeer.get(id) ?? defaults;
    const canSendFiles = hosting || id === '1' || (room.memberFilesAllowed && individual.filesAllowed);
    return { id, nickname, ip: ip(id), canSendFiles, canResumeFiles: canSendFiles,
      route: id === '4' ? (hosting ? 'tcp' : 'relay') : 'direct',
      latencyMs: id === '4' ? 53 : 12 + Number(id) * 3, ...(hosting ? individual : {}) };
  }

  function loadScene(name, address = friend, nickname = nicknameInput.value.trim()) {
    selectScene(name === 'check-passed' ? 'home' : name);
    room = { phase: 'idle', address: own, ip: '', peers: [], transfers: [], sent: 0, received: 0, nickname };
    if (name === 'no-ipv6') room.address = '';
    const recovered = name === 'recovered';
    if (recovered) name = 'member';
    if (['requests', 'empty', 'full', 'member', 'incoming', 'paused', 'voice', 'managed-files'].includes(name)) {
      const member = ['member', 'incoming', 'paused', 'voice'].includes(name);
      room.demoVoice = name === 'voice';
      const self = member ? 3 : 1;
      room.phase = member ? 'joined' : 'hosting';
      room.fileSettings = fileSettings;
      // Switching to the member scene shows seat 3's effective permissions.
      if (!member) perPeer.clear();
      const ownPermissions = perPeer.get(String(self)) ?? defaults;
      for (const { roomKey, peerKey } of permissions) {
        if (!member) group[roomKey] = true;
        room[roomKey] = group[roomKey] !== false && ownPermissions[peerKey];
      }
      room.ip = ip(self);
      const sampleHost = member ? demoRecentRooms.find(entry => entry.address === address)?.host : '';
      if (member) room.address = address;
      else Object.assign(room, { acceptingRequests: true, address: '[' + own + ']:52631' });
      const count = name === 'full' ? 32 : name === 'empty' ? 1 : 4;
      for (let n = 1; n <= count; n++) {
        if (n === self) continue;
        let name = demoNames[n - 1] || '朋友 ' + n;
        if (sampleHost) {
          if (n === 1) name = sampleHost;
          else if (name === sampleHost) name = demoNames[0];
        }
        room.peers.push(demoMember(String(n), name));
      }
      if (count === 4) room.peers.push(demoMember('7', '星野'));
      if (name === 'managed-files') {
        room.transfers.push({
          id: 'demo-to-host', incoming: true, phase: 'offered', hostTransfer: true,
          location: inboxLocation(fileSettings), customPath: fileSettings.customPath, peer: peerLabel(room.peers[2]),
          fileName: '比赛录像.zip', size: 8388608, completed: 0, resumable: true
        }, {
          id: 'demo-from-host', incoming: false, phase: 'done', path: 'host',
          peer: peerLabel(room.peers[0]), fileName: '联机地图包.zip',
          size: 6291456, completed: 6291456, resumable: false
        });
        room.memberFileTasks = [
          { id: 'demo-direct', senderId: '2', receiverId: '3', sender: room.peers[0].nickname,
            receiver: room.peers[1].nickname, fileName: '周末联机地图.zip',
            phase: 'sending', path: 'direct', completed: 1572864, size: 4194304, demoBytesPerSecond: 1572864 },
          { id: 'demo-relay', senderId: '3', receiverId: '4', sender: room.peers[1].nickname,
            receiver: room.peers[2].nickname, fileName: '游戏存档.zip',
            phase: 'sending', path: 'relay', completed: 3145728, size: 5242880, demoBytesPerSecond: 786432 }
        ];
      }
      if (name === 'paused') {
        room.demoResume = [{ id: 'demo-paused', name: '周末联机地图.zip', size: 3628544,
          peer: peerLabel(room.peers[1]), peerId: room.peers[1].id, completed: 1048576 }];
      }
      if (name === 'incoming' && fileSettings.acceptIncoming && room.peers[1].canSendFiles) {
        room.transfers.push({ id: 'sample', incoming: true, phase: 'offered', location: inboxLocation(fileSettings), customPath: fileSettings.customPath, peer: peerLabel(room.peers[1]),
          fileName: '周末联机地图.zip', size: 3628544, completed: 0, resumable: true });
      }
      if (name === 'requests') {
        room.peers.push({ id: '5', pending: true, code: '061842', nickname: '小满', avatar: 2 },
                        { id: '6', pending: true, code: '735290', nickname: '阿果' });
      }
      if (recovered) for (const p of room.peers) Object.assign(p, {route: 'direct', latencyMs: 12 + Number(p.id) * 3});
      if (count > 1) Object.assign(room, { sent: 12854, received: 9361 });
    } else if (name === 'checking') {
      Object.assign(room, { phase: 'checking', verification: { expiresAt: Date.now() + 180000 } });
    } else if (name === 'check-passed') {
      room.message = '房主公网测试通过。手机已连到 TCP 52631。';
    } else if (name === 'check-expired') {
      Object.assign(room, { phase: 'error', diagnostics: { tcpPort: '52631' }, message: '未收到手机确认。请先检查移动数据是否支持 IPv6，再检查 Windows 防火墙和路由器的 TCP 52631 入站规则。' });
    } else if (name === 'waiting') {
      Object.assign(room, { phase: 'waiting', address, code: '028179' });
    } else if (name === 'error') {
      Object.assign(room, { phase: 'error', message: '没能连上房主。请确认房间还开着，再试一次。' });
    }
    byId('address').value = friend;
  }

  function reset() {
    accessDialog.close();
    accessError = '';
    if (scene.value === 'check-expired') displayAccess('waiting');
    state = null;
    loadScene(scene.value);
    render(room);
    if (['incoming', 'paused', 'managed-files'].includes(scene.value)) roomTalk.showView('files');
    if (scene.value === 'incoming' && !fileSettings.acceptIncoming) toast('文件接收已关闭，本次请求已自动拒绝。');
    schedulePoll();
  }

  byId('demo-tools').hidden = false;
  byId('demo-confirm').onclick = () => {
    if (room.phase !== 'checking') return;
    loadScene(Date.now() < room.verification.expiresAt ? 'check-passed' : 'check-expired', friend, room.nickname);
    render(room);
    schedulePoll();
  };
  byId('demo-accept').onclick = () => {
    loadScene('member', room.address, room.nickname);
    render(room);
  };
  for (const button of roleButtons) {
    button.onclick = () => {
      const role = button.dataset.demoRole;
      if (role === previewRole) return;
      selectScene(role === 'host' ? 'requests' : 'member');
      reset();
    };
  }
  scene.onchange = reset;
  byId('demo-reset').onclick = reset;
  const initialScene = { '#demo-ipv6': 'no-ipv6', '#demo-voice': 'voice', '#demo-mixed': 'member', '#demo-native': 'member' };
  loadScene(initialScene[location.hash] || 'home');

  return command => {
    const action = command?.action;
    const policy = permissions.find(({ kind }) =>
      ['allowMember', 'blockMember', 'allowPeer', 'blockPeer'].some(prefix => prefix + kind === action));
    if (policy || action === 'resetPeerPermissions') {
      if (room.phase !== 'hosting') throw new Error('只有房主可以修改成员权限。');
      if (action.includes('Member')) {
        group[policy.roomKey] = room[policy.roomKey] = action.startsWith('allow');
      } else {
        const peer = room.peers.find(p => p.id === command.peerId && !p.pending);
        if (!peer) throw new Error('该成员已离开房间。');
        const next = policy ? { ...(perPeer.get(peer.id) ?? defaults), [policy.peerKey]: action.startsWith('allow') } : defaults;
        perPeer.set(peer.id, next);
        Object.assign(peer, next);
      }
      return room;
    }
    switch (action) {
      case 'create': loadScene('requests', friend, command.nickname); break;
      case 'testAccess':
        if (!room.address && room.phase === 'idle') throw new Error('没有可用的公网 IPv6。');
        loadScene('checking');
        break;
      case 'stop': loadScene('home'); break;
      case 'join': loadScene('waiting', command.address, command.nickname); break;
      case 'pauseRequests':
      case 'resumeRequests':
        if (room.phase !== 'hosting') throw new Error('只有房主可以设置加入申请。');
        room.acceptingRequests = command.action === 'resumeRequests';
        break;
      case 'allow':
      case 'deny': {
        const applicant = room.peers.find(person => person.id === command.id && person.pending);
        if (!applicant) throw new Error('该申请已失效。');
        room.peers = room.peers.filter(person => person !== applicant);
        if (command.action === 'allow') {
          room.peers.push(demoMember(command.id, applicant.nickname));
        }
        break;
      }
      case 'setFileSettings':
        localStorage.setItem(demoFilesKey, JSON.stringify(command.fileSettings));
        fileSettings = room.fileSettings = command.fileSettings;
        break;
      case 'offerFile': {
        const peer = room.peers.find(p => p.canSendFiles && p.id === command.peerId);
        if (!peer) throw new Error('对方已离开房间。');
        if (command.priorId) room.demoResume = [];
        room.transfers.unshift({ ...command, incoming: false, phase: 'offered', peer: peerLabel(peer),
          hostTransfer: room.phase === 'hosting' || peer.ip.endsWith('.1'), relayOnly: fileSettings.relayOnly,
          completed: command.priorId ? 1048576 : 0 });
        break;
      }
      case 'stopMemberFile':
        room.memberFileTasks = room.memberFileTasks.filter(job => job.id !== command.id);
        break;
      case 'dismissFile':
        room.transfers = room.transfers.filter(job => job.id !== command.id);
        break;
      case 'acceptFile':
      case 'rejectFile':
      case 'cancelFile':
      case 'pauseFile': {
        const job = room.transfers.find(item => item.id === command.id);
        job.phase = { acceptFile: 'receiving', rejectFile: 'rejected', cancelFile: 'cancelled', pauseFile: 'paused' }[command.action];
        break;
      }
      case undefined:
        if (room.phase === 'checking' && Date.now() >= room.verification.expiresAt)
          loadScene('check-expired', friend, room.nickname);
        for (const job of room.transfers) {
          if (job.phase === 'offered' && !job.incoming) job.phase = 'sending';
          else if (job.phase === 'receiving' || job.phase === 'sending') {
            const previous = job.completed;
            job.completed = Math.min(job.size, job.completed + Math.ceil(job.size / 6));
            job.path = job.hostTransfer ? 'host' : job.relayOnly || job.completed >= job.size / 2 ? 'relay' : 'direct';
            if (job.path === 'direct') {
              const counter = job.incoming ? 'directReceived' : 'directSent';
              room[counter] = (room[counter] || 0) + job.completed - previous;
            }
            if (job.completed === job.size) job.phase = 'done';
          }
        }
        if (room.peers.length) {
          room.sent += 7;
          room.received += 4;
        }
        break;
      default: throw new Error('此操作暂不可用。');
    }
    return room;
  };
}

const preview = !window.chrome?.webview && (['17895', '17896'].includes(location.port) ||
  location.port === '17900' || (location.port === '17891' && location.search === '?preview'));
const isDemoHash = () => ['#demo', '#demo-ipv6', '#demo-dark', '#demo-light', '#demo-voice', '#demo-mixed', '#demo-native'].includes(location.hash);
function syncDesktopTheme(choice, ready = false) {
  if (!window.chrome?.webview) return;
  const titlebarVisible = ready && desktopTitlebarVisible();
  return request({ action: 'setTheme', dark: choice === 'dark', ready, titlebarVisible }).catch(() => {});
}

function desktopTitlebarVisible() {
  // WebView2 reports independently rounded edges at fractional display scaling.
  const edgeTolerance = 0.01;
  const bar = byId('window-bar').getBoundingClientRect();
  let previousRight = bar.left;
  return document.documentElement.classList.contains('desktop') && Math.abs(bar.top) <= edgeTolerance &&
    ['window-title', 'theme-picker', 'minimize', 'maximize', 'close-window'].every(id => {
      const node = byId(id);
      const rect = node.getBoundingClientRect();
      const visible = getComputedStyle(node).visibility === 'visible' && rect.width > 0 &&
        rect.height > 0 && rect.left >= previousRight - edgeTolerance && rect.right <= bar.right + edgeTolerance &&
        rect.top >= bar.top - edgeTolerance && rect.bottom <= bar.bottom + edgeTolerance;
      previousRight = rect.right;
      return visible;
    });
}

function setupTheme() {
  const key = 'bridge-room.theme';
  const buttons = document.querySelectorAll('#theme-picker button');
  const sky = byId('home-sky');
  const previewTheme = preview && /^#demo-(dark|light)$/.exec(location.hash)?.[1];
  let theme = 'dark';
  try {
    if (localStorage.getItem(key) === 'light') theme = 'light';
  } catch { /* Storage is optional. */ }
  if (previewTheme) theme = previewTheme;

  function apply(choice) {
    document.documentElement.dataset.theme = choice;
    for (const button of buttons) {
      button.setAttribute('aria-pressed', String(button.dataset.themeChoice === choice));
    }
    sky.src = choice === 'light' ? '/home-orbit-day.png' : '/home-orbit.png';

  }

  apply(theme);
  for (const button of buttons) {
    button.addEventListener('click', () => {
      const choice = button.dataset.themeChoice;
      apply(choice);
      void syncDesktopTheme(choice);
      if (previewTheme) history.replaceState(null, '', '#demo-' + choice);
      try { localStorage.setItem(key, choice); }
      catch { /* Continue with the selected theme for this session. */ }
    });
  }
}
setupTheme();

const demoRequest = preview && isDemoHash() ? setupDemo() : null;
if (preview) {
  document.querySelector('.preview-tools').hidden = false;
  byId('try-demo').hidden = !!demoRequest;
  window.addEventListener('hashchange', () => {
    if (isDemoHash() || demoRequest) location.reload();
  });
}

async function request(body) {
  if (demoRequest) return demoRequest(body);
  const options = { headers: { 'X-Bridge-Token': token }, cache: 'no-store' };
  if (body) {
    options.method = 'POST';
    options.headers['Content-Type'] = 'application/json';
    options.body = JSON.stringify(body);
  }
  if (!body && typeof AbortSignal.timeout === 'function') {
    options.signal = AbortSignal.timeout(9000);
  }
  const result = await fetch(body ? '/api/action' : '/api/status', options);
  const data = await result.json();
  if (!result.ok || data.error) throw new Error(data.error || '请求失败，请刷新页面重试。');
  return data;
}

function schedulePoll() {
  clearTimeout(pollTimer);
  const transferring = [...state?.transfers || [], ...state?.memberFileTasks || []].some(job => ['sending', 'receiving', 'verifying'].includes(job.phase));
  const interval = state?.phase === 'checking' ? 1000 : 1200;
  if (!pendingAction) pollTimer = setTimeout(poll, transferring ? 400 : interval);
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

byId('cleanup-network').onclick = () => {
  if (!window.confirm('移除联机小屋的专用网卡和防火墙规则？系统 TAP 驱动会保留，下次联机会重新创建网卡。')) return;
  act('cleanupNetwork');
};

async function act(action, fields = {}, previousRoom = null) {
  if (pendingAction || !online) return;
  if (action === 'create' || action === 'join') {
    const nickname = saveNickname();
    if (nickname === null) {
      joinDialog.close();
      nicknameInput.focus();
      return;
    }
    fields = { ...fields, nickname };
    if (action === 'join') fields.avatar = avatars.current();
  }
  clearTimeout(pollTimer);
  generation++;
  pendingAction = action;
  controls();
  setError('');
  if (action === 'testAccess') {
    setText('copy-status', '');
    if (state) delete state.diagnostics;
    displayAccess('waiting', '正在检查本机网络…');
  } else if (action === 'create' || action === 'join') {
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
    render(data);
    if (action === 'cleanupNetwork' && data.phase === 'idle' && data.message) toast(data.message);
    if (action === 'allow') toast('已同意，等朋友连上就可以玩了。');
    if (action === 'deny') toast('已拒绝加入请求。');
  } catch (error) {
    if (action === 'testAccess') {
      displayAccess('failed', error.message || '公网测试失败，请重试。');
      return;
    }
    if (previousRoom) {
      try { render(await request()); }
      catch { setOnline(false); }
    } else if (state) render(state);
    const message = error.message === 'Failed to fetch' ? '请求未完成，请检查本地服务。' : error.message;
    if (action === 'resetPeerPermissions' || /^(allow|block)Peer/.test(action)) {
      if (peerDialog.open && peerDialog.dataset.peerId === fields.peerId) {
        setText('peer-error', message);
        peerDialog.scrollTop = 0;
      } else toast(message);
    } else if (editingFolder && action === 'setFileSettings' && fields.fileSettings.location === 'custom' &&
        fields.fileSettings.customPath === customPath.value.trim().replace(/^"(.+)"$/, '$1')) {
      folderError(message);
    } else if (!settings.hidden && (/^(allow|block)Member/.test(action) ||
        ['resumeRequests', 'pauseRequests', 'setFileSettings', 'openReceiveFolder'].includes(action))) {
      setText('settings-error', message);
      settings.scrollTop = 0;
    } else if (action === 'allow' || action === 'deny') {
      toast(message);
    } else if (action === 'join' && !byId('home').hidden) {
      openJoinDialog(message);
    } else setError(message);
  } finally {
    pendingAction = '';
    controls();
    if (action === 'join' && joinDialog.open) byId('address').focus();
    schedulePoll();
  }
}

// Canonicalize before releasing a working room, including bracketed or expanded IPv6.
function publicIPv6(raw) {
  const value = raw.trim();
  const bracketed = value.match(/^\[([^\]]+)\](?::([0-9]{1,5}))?$/);
  const address = bracketed ? bracketed[1] : value;
  const port = bracketed?.[2] === undefined ? 41891 : Number(bracketed[2]);
  if (port < 1024 || port > 65535) return '';
  if (!/^[23][0-9a-f]{3}:[0-9a-f:.]+$/i.test(address)) return '';
  try {
    const host = new URL('http://[' + address + ']/').hostname;
    return host + ':' + port;
  } catch {
    return '';
  }
}

function openChange(switchRole) {
  const host = state.phase === 'hosting';
  if (switchRole && state.phase !== 'joined') return;
  const heading = switchRole ? byId('switch-role').textContent : byId('stop').textContent;
  setText('change-title', heading + '？');
  const effect = host ? '确认后会解散当前房间，所有人都会断开。' : '你将离开当前房间，其他人可以继续玩。';
  const next = '随后创建自己的房间。';
  const active = state.transfers?.some(job => ['offered', 'preparing', 'sending', 'receiving', 'verifying'].includes(job.phase));
  setText('change-effect', effect + (active ? '文件传输会中断，支持续传的任务可在重进房后继续。' : '') + (switchRole ? next : ''));
  setText('confirm-change', switchRole ? '离开并创建' : heading);
  byId('change-form').dataset.actionName = switchRole ? 'create' : 'stop';
  changeDialog.showModal();
}

byId('switch-role').addEventListener('click', () => openChange(true));
byId('stop').addEventListener('click', () => openChange(false));
byId('cancel-change').addEventListener('click', () => changeDialog.close());
byId('change-form').addEventListener('submit', event => {
  event.preventDefault();
  const action = event.currentTarget.dataset.actionName;
  changeDialog.close();
  void act(action, {}, state);
});

const historyKey = demoRequest ? 'bridge-room.demo.history' : 'bridge-room.history';
const historyLimit = 10;
let temporaryHistory;

function recentRooms() {
  if (temporaryHistory) return temporaryHistory;
  const initial = demoRequest ? demoRecentRooms : [];
  try {
    const saved = localStorage.getItem(historyKey);
    if (saved === null) return initial;
    const records = JSON.parse(saved);
    return records.filter(item => typeof item?.address === 'string' && item.address &&
      publicIPv6(item.address) && typeof item.host === 'string' &&
      Number.isFinite(new Date(item.joined).getTime())).slice(0, historyLimit)
      .map(item => ({ ...item, address: publicIPv6(item.address) }));
  } catch { return initial; }
}

function saveRooms(records) {
  try {
    if (records.length || demoRequest) localStorage.setItem(historyKey, JSON.stringify(records));
    else localStorage.removeItem(historyKey);
    temporaryHistory = null;
  } catch { temporaryHistory = records; }
}

function rememberRoom(data) {
  const address = publicIPv6(data.address);
  if (!address) return;
  const host = data.peers.find(peer => peer.ip.endsWith('.1'))?.nickname || '';
  const others = recentRooms().filter(item => item.address !== address);
  saveRooms([{ address, host, joined: Date.now() }, ...others].slice(0, historyLimit));
}

function renderHistory() {
  const records = recentRooms();
  byId('history-empty').hidden = !!records.length;
  byId('history-warning').hidden = !temporaryHistory;
  byId('clear-history').hidden = !records.length;
  byId('confirm-clear-history').hidden = true;
  const list = byId('history-list');
  list.replaceChildren();
  for (const { address, host, joined } of records) {
    const row = document.createElement('li');
    const pick = document.createElement('button');
    pick.type = 'button';
    pick.className = 'history-pick';
    pick.title = '填入房间地址';
    if (host) {
      const name = document.createElement('bdi');
      name.textContent = host;
      pick.append(name, ' 的房间');
    }
    const ip = document.createElement('span');
    ip.dir = 'ltr';
    ip.textContent = address;
    pick.append(ip);
    pick.onclick = () => {
      const input = byId('address');
      input.value = address;
      setAddressError('');
      input.focus();
      input.select();
    };
    const when = document.createElement('time');
    const date = new Date(joined);
    when.dateTime = date.toISOString();
    when.textContent = date.toLocaleDateString('zh-CN', { month: 'numeric', day: 'numeric' });
    when.title = date.toLocaleString('zh-CN');
    const remove = document.createElement('button');
    remove.type = 'button';
    remove.className = 'plain';
    remove.textContent = '移除';
    remove.setAttribute('aria-label', '移除房间记录 ' + address);
    remove.onclick = () => {
      saveRooms(recentRooms().filter(item => item.address !== address));
      renderHistory();
    };
    row.append(pick, when, remove);
    list.append(row);
  }
}

byId('clear-history').onclick = () => {
  byId('clear-history').hidden = true;
  byId('confirm-clear-history').hidden = false;
  byId('cancel-clear').focus();
};
byId('cancel-clear').onclick = renderHistory;
byId('confirm-clear').onclick = () => {
  saveRooms([]);
  renderHistory();
  byId('address').focus();
};

function openJoinDialog(message = '') {
  renderHistory();
  setAddressError(message);
  joinDialog.showModal();
  joinDialog.scrollTop = 0;
  byId('address').select();
}

byId('choose-join').addEventListener('click', () => openJoinDialog());
byId('join-close').addEventListener('click', () => joinDialog.close());

function setAddressError(message) {
  setText('address-error', message);
  byId('address-error').hidden = !message;
  byId('address').setAttribute('aria-invalid', String(!!message));
}

byId('address').addEventListener('input', () => setAddressError(''));
byId('create').addEventListener('click', () => act('create'));
byId('test-access').addEventListener('click', () => act('testAccess'));
byId('join-form').addEventListener('submit', event => {
  event.preventDefault();
  const address = publicIPv6(byId('address').value);
  if (!address || address.split(']')[0] === publicIPv6(state.address).split(']')[0]) {
    setError('');
    let message = '请粘贴完整房间地址，格式为 [IPv6]:端口，端口范围为 1024 至 65535。';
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
  const { action, id, senderId, receiverId } = button.dataset;
  if (action === 'stopMemberFile') {
    void act(action, { id, senderId, receiverId });
  } else {
    void act(action, id ? { id } : {});
  }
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
    setAddressError(message);
  }
}
byId('paste').addEventListener('click', () => pasteAddress(byId('address')));
byId('copy').addEventListener('click', async () => {
  try {
    await navigator.clipboard.writeText(state.address);
    toast('房间地址已复制，发给朋友就可以了。');
  } catch {
    if (!showAddress.checked) {
      toast('复制失败，请在「房间设置」中显示房间地址后手动复制。');
      return;
    }
    const range = document.createRange();
    range.selectNodeContents(byId('host-address'));
    const selection = window.getSelection();
    selection.removeAllRanges();
    selection.addRange(range);
    toast('地址已选中，请按 Ctrl + C 复制。');
  }
});
byId('help').addEventListener('click', () => byId('guide').showModal());

const ipv6Guide = byId('ipv6-guide');
const setupSteps = [...ipv6Guide.querySelectorAll('.setup-steps button')];
const setupModes = [...ipv6Guide.querySelectorAll('.setup-modes button')];
let setupStep = 0;

function updateSetupStatus() {
  if (!ipv6Guide.open) return;
  const canCheck = online && ['idle', 'error'].includes(state.phase);
  const hasAddress = canCheck && !!state.address;
  const message = !online ? '本机服务连接中断，正在重试'
    : !canCheck ? '回到联机首页后可检查本机地址'
    : hasAddress ? '已检测到公网 IPv6 地址' : '未检测到公网 IPv6 地址';
  byId('setup-status').classList.toggle('available', hasAddress);
  setText('setup-status', (demoRequest ? '演示 · ' : '') + message);
}

function showSetupStep(index) {
  setupStep = index;
  for (const [i, button] of setupSteps.entries()) {
    button.setAttribute('aria-current', i === index ? 'step' : 'false');
    byId(button.getAttribute('aria-controls')).hidden = i !== index;
  }
  byId('setup-prev').hidden = index === 0;
  const next = setupSteps[index + 1];
  setText('setup-next', next ? '下一步 · ' + next.querySelector('b').textContent : '返回');
  ipv6Guide.querySelector('.setup-body').scrollTop = 0;
  ipv6Guide.querySelector('section:not([hidden]) h3').focus({ preventScroll: true });
}

for (const [index, step] of setupSteps.entries()) {
  step.onclick = () => showSetupStep(index);
}
for (const mode of setupModes) {
  mode.onclick = () => {
    for (const option of setupModes) {
      option.setAttribute('aria-pressed', String(option === mode));
      byId(option.getAttribute('aria-controls')).hidden = option !== mode;
    }
  };
}
byId('setup-back').onclick = () => ipv6Guide.close();
byId('setup-prev').onclick = () => showSetupStep(setupStep - 1);
byId('setup-next').onclick = () => {
  if (setupStep === setupSteps.length - 1) ipv6Guide.close();
  else showSetupStep(setupStep + 1);
};
byId('copy-isp').onclick = async () => {
  const message = byId('isp-request');
  try {
    await navigator.clipboard.writeText(message.textContent);
    setText('copy-isp-status', '已复制');
  } catch {
    window.getSelection().selectAllChildren(message);
    setText('copy-isp-status', '已选中，请按 Ctrl + C 复制');
  }
};

function openIPv6Guide(failedTest = false) {
  setText('copy-isp-status', '');
  const troubleshoot = failedTest && !!state?.address;
  const port = troubleshoot && state.diagnostics?.tcpPort;
  setText('setup-port', port ? '本次测试 TCP ' + port : '');
  byId('setup-timeout').open = troubleshoot && state.message?.startsWith('未收到手机确认');
  ipv6Guide.showModal();
  updateSetupStatus();
  showSetupStep(troubleshoot ? setupSteps.length - 1 : 0);
}
for (const button of document.querySelectorAll('[aria-controls="ipv6-guide"]')) {
  button.onclick = () => openIPv6Guide(button.id === 'access-help');
}
const contactStatus = byId('contact-status');
byId('guide').addEventListener('close', () => { contactStatus.textContent = ''; });
for (const button of document.querySelectorAll('#guide [data-copy]')) {
  button.addEventListener('click', async () => {
    const number = byId(button.dataset.copy);
    const label = button.dataset.copy === 'contact-qq' ? 'QQ 号' : '群号';
    try {
      await navigator.clipboard.writeText(number.textContent);
      contactStatus.textContent = label + '已复制';
    } catch {
      window.getSelection().selectAllChildren(number);
      contactStatus.textContent = label + '已选中，请按 Ctrl + C 复制。';
    }
  });
}

async function startInterface() {
  if (window.chrome?.webview) {
    showPanel('home');
    await Promise.all([poll(), byId('home-sky').decode().catch(() => {})]);
    performance.mark('bridge-home-ready');
    await syncDesktopTheme(document.documentElement.dataset.theme, true);
  } else {
    await poll();
    if (demoRequest && location.hash === '#demo-ipv6') openIPv6Guide();
  }
}

if (typeof roomTalk !== 'undefined') {
  void startInterface();
} else if (preview && location.host === '127.0.0.1:17895') {
  // A running copy of the old development proxy may lack the new scripts and WS route.
  location.replace('http://127.0.0.1:17896/' + (isDemoHash() ? location.hash : ''));
} else {
  setError('聊天组件未加载，请刷新或重新启动联机小屋。');
}

function setupDesktopTitlebar() {
  document.documentElement.classList.add('desktop');
  const frame = document.querySelector('.app-window');
  const title = byId('window-title');
  const maximize = byId('maximize');
  function windowAction(action) {
    return request({ action }).catch(error => toast(error.message));
  }
  function updateMaximized(result) {
    if (!result) return;
    frame.classList.toggle('maximized', result.maximized);
    maximize.title = result.maximized ? '还原' : '最大化';
    maximize.setAttribute('aria-label', maximize.title);
  }
  async function toggleMaximized() {
    if (maximize.disabled) return;
    maximize.disabled = true;
    try {
      updateMaximized(await windowAction('toggleWindowMaximized'));
    } finally {
      maximize.disabled = false;
    }
  }
  byId('minimize').onclick = () => windowAction('minimizeWindow');
  byId('close-window').onclick = () => windowAction('closeWindow');
  maximize.onclick = toggleMaximized;
  title.addEventListener('dblclick', toggleMaximized);
  let dragStart;
  title.addEventListener('pointerdown', event => {
    if (event.button !== 0 || !event.isPrimary) return;
    dragStart = { x: event.clientX, y: event.clientY };
    title.setPointerCapture(event.pointerId);
  });
  title.addEventListener('lostpointercapture', () => { dragStart = null; });
  title.addEventListener('pointermove', event => {
    if (!dragStart || !title.hasPointerCapture(event.pointerId) || !event.buttons) return;
    if (Math.hypot(event.clientX - dragStart.x, event.clientY - dragStart.y) < 4) return;
    dragStart = null;
    title.releasePointerCapture(event.pointerId);
    void windowAction('dragWindow');
  });
  let resizeTimer;
  window.addEventListener('resize', () => {
    clearTimeout(resizeTimer);
    resizeTimer = setTimeout(async () => updateMaximized(await windowAction('windowMaximized')), 100);
  });
}

// Browser controls simulate the window without invoking native actions.
function setupPreview() {
  document.documentElement.classList.add('preview');
  const frame = document.querySelector('.app-window');
  const bar = byId('window-bar');
  const title = byId('window-title');
  const maximize = byId('maximize');
  const reopen = byId('reopen');
  byId('minimize').setAttribute('aria-label', '最小化预览');
  maximize.setAttribute('aria-label', '最大化预览');
  byId('close-window').title = '关闭预览，保留本地服务';
  bar.hidden = false;

  function toggleSize() {
    const full = frame.classList.toggle('maximized');
    maximize.title = full ? '还原' : '最大化';
    maximize.setAttribute('aria-label', maximize.title + '预览');
  }
  maximize.addEventListener('click', toggleSize);
  title.addEventListener('dblclick', toggleSize);
  function hidePreview(minimized) {
    reopen.textContent = minimized ? '还原 联机小屋' : '重新打开 联机小屋';
    reopen.classList.toggle('minimized', minimized);
    reopen.hidden = false;
    reopen.focus();
  }
  byId('minimize').addEventListener('click', () => hidePreview(true));
  byId('close-window').addEventListener('click', () => hidePreview(false));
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
  setupDesktopTitlebar();
} else {
  setupPreview();
}
