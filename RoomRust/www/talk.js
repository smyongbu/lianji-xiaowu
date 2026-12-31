'use strict';

const roomTalk = (() => {
  const el = id => document.getElementById(id);
  const text = new TextEncoder();
  const decode = new TextDecoder();
  const [CHAT, LISTEN, SPEAK, LEAVE, AUDIO] = [1, 2, 3, 4, 5];
  const FILTER = 7, CLEAR = 8, IMAGE = 10;
  const maxImageBytes = 256 * 1024;
  const maxHistoryImages = 12;
  const maxClipboardBytes = 20 * 1024 * 1024;
  const members = new Map(), playback = new Map();
  const log = el('chat-log'), input = el('chat-input'), panel = el('chat-panel');
  const viewer = el('chat-image-viewer'), fullImage = el('chat-image-full');
  const imageUrls = new Map();
  let imageDraft, imageRevision = 0, preparingImage = false, canSendImage = false;
  let running = false, ready = false, preview = false, intro = 0, unread = 0;
  let socket, retry, self, context, stream, capture, source, attempt = 0;
  let joining = false, pendingMic = false, loaded = false, inCall = false;
  let canWrite = true, canJoin = true;
  const autoOpen = el('chat-auto-open'), showUnread = el('chat-show-unread');
  const messageSize = el('chat-size'), master = el('voice-volume'), chatNoise = el('chat-noise');

  function notice(message = '') {
    el('talk-notice').hidden = !message;
    el('talk-notice').textContent = message;
  }

  function refresh() {
    el('chat-count').hidden = !showUnread.checked || !unread;
    el('chat-count').textContent = unread > 99 ? '99+' : String(unread);
    el('chat-readonly').hidden = canWrite;
    input.disabled = el('emoji-toggle').disabled = !ready || !canWrite;
    el('chat-send').disabled = input.disabled || preparingImage ||
      !(input.value.trim() || (canSendImage && imageDraft));
    el('voice-join').hidden = inCall;
    el('voice-join').disabled = !ready || !canJoin || joining;
    el('voice-join-label').textContent = !canJoin ? '语音受限' : joining ? '正在加入…' :
      '加入语音' + (members.size ? ' · ' + members.size : '');
    el('voice-leave').hidden = el('mic-toggle').hidden = !inCall;
    el('mic-toggle').disabled = pendingMic;
    const active = preview ? members.get(self)?.mode === SPEAK : !!stream;
    el('mic-toggle').setAttribute('aria-pressed', String(active));
    el('mic-label').textContent = pendingMic ? '授权中…' : active ? '静音' : '开麦';
    el('chat-clear').disabled = !ready || !log.children.length;
    el('noise-option').hidden = el('deafen').hidden = !inCall;
    const muted = master.valueAsNumber === 0;
    el('deafen').disabled = muted;
    el('deafen').setAttribute('aria-pressed', String(deaf || muted));
    el('deafen').title = muted ? '请在房间设置中调高语音播放音量' : deaf ? '恢复所有朋友的声音' : '关闭所有朋友的声音';
    el('deafen').setAttribute('aria-label', el('deafen').title);
    refreshWaves();
    refreshPeers();
  }

  const views = {
    members: { button: el('members-toggle'), title: '房间成员' },
    chat: { button: el('chat-toggle'), title: '房间聊天' },
    files: { button: el('files-toggle'), title: '传送列表' },
    settings: { button: el('details'), title: '房间设置' }
  };

  function showView(view) {
    const open = view === 'chat';
    for (const [key, { button }] of Object.entries(views)) {
      el(button.getAttribute('aria-controls')).hidden = key !== view;
      if (key === view) button.setAttribute('aria-current', 'page');
      else button.removeAttribute('aria-current');
    }
    el('page-title').textContent = views[view].title;
    el('chat-toggle').setAttribute('aria-expanded', String(open));
    showEmoji(false);
    if (open) {
      unread = 0;
      followTail = true;
      log.scrollTop = log.scrollHeight;
      if (ready && canWrite && !preview) input.focus({ preventScroll: true });
    }
    refresh();
  }

  // Keep the latest message visible as the voice roster or emoji tray resizes the log.
  let followTail = true;
  log.addEventListener('scroll', () => {
    if (!panel.hidden) followTail = log.scrollHeight - log.scrollTop - log.clientHeight < 32;
  });
  new ResizeObserver(() => {
    if (followTail && !panel.hidden) log.scrollTop = log.scrollHeight;
  }).observe(log);

  function releaseImage(row) {
    const url = imageUrls.get(row);
    if (!url) return;
    if (fullImage.getAttribute('src') === url) viewer.close();
    URL.revokeObjectURL(url);
    imageUrls.delete(row);
  }

  function clearMessages() {
    for (const row of imageUrls.keys()) releaseImage(row);
    log.replaceChildren();
  }

  viewer.addEventListener('close', () => {
    if (!viewer.open) fullImage.removeAttribute('src');
  });

  function addMessage(number, name, message, replay = false) {
    const tail = log.scrollHeight - log.scrollTop - log.clientHeight < 32;
    const row = document.createElement('p');
    const sender = document.createElement('bdi');
    sender.textContent = name;
    if (number === self) row.className = 'mine';
    row.append(sender);
    if (message instanceof Blob) {
      if (imageUrls.size >= maxHistoryImages) {
        const oldestImage = imageUrls.keys().next().value;
        releaseImage(oldestImage);
        oldestImage.remove();
      }
      const url = URL.createObjectURL(message);
      imageUrls.set(row, url);
      const button = document.createElement('button');
      button.type = 'button';
      button.className = 'chat-image';
      button.setAttribute('aria-label', name + '的图片，点击放大');
      const image = document.createElement('img');
      image.alt = '聊天图片';
      image.loading = 'lazy';
      image.src = url;
      image.onload = () => {
        if (followTail && !panel.hidden) log.scrollTop = log.scrollHeight;
      };
      button.append(image);
      button.onclick = () => {
        fullImage.src = url;
        viewer.showModal();
      };
      row.append(button);
    } else {
      const bubble = document.createElement('span');
      bubble.textContent = message;
      row.append(bubble);
    }
    log.append(row);
    if (log.children.length > 80) {
      releaseImage(log.firstElementChild);
      log.firstElementChild.remove();
    }
    if (panel.hidden && !replay && number !== self) unread++;
    if (tail || number === self || replay) log.scrollTop = log.scrollHeight;
    refresh();
  }

  const filters = new Map(), volumes = new Map(), waves = new Map();
  const options = el('friend-audio');
  const noise = el('noise');
  const emoji = el('quick-emoji');
  let peers = new Map(), selected, deaf = false, timer;
  const gainFor = seat => (volumes.get(seat) ?? 100) / 100 * (master.valueAsNumber / 100);
  const blocked = seat => !!(filters.get(seat) & 2);
  const quiet = seat => seat !== self && (deaf || blocked(seat) || !gainFor(seat));
  const nameFor = seat => peers.get(seat)?.nickname || members.get(seat)?.name ||
    (seat === 1 ? '房主' : '成员 ' + seat);

  const noiseKey = 'bridge-room.noise-suppression';
  const settingsKey = 'bridge-room.chat-preferences';
  let resetTimer;
  function settingsStatus(message = '') {
    el('chat-settings-status').textContent = message;
    el('chat-settings-status').hidden = !message;
  }

  function savePreferences(reset = false) {
    clearTimeout(resetTimer);
    el('chat-restored').textContent = '';
    try {
      localStorage.setItem(settingsKey, JSON.stringify({
        autoOpen: autoOpen.checked, unread: showUnread.checked, size: messageSize.value, volume: master.valueAsNumber
      }));
      localStorage.setItem(noiseKey, noise.checked ? 'on' : 'off');
      settingsStatus();
      if (reset) {
        el('chat-restored').textContent = '已恢复';
        resetTimer = setTimeout(() => { el('chat-restored').textContent = ''; }, 1800);
      }
    } catch {
      settingsStatus('无法保存到本机，偏好仅在本次窗口中生效。');
    }
  }

  function loadPreferences() {
    try {
      noise.checked = localStorage.getItem(noiseKey) !== 'off';
      const saved = JSON.parse(localStorage.getItem(settingsKey));
      autoOpen.checked = saved?.autoOpen === true;
      showUnread.checked = saved?.unread !== false;
      if (['normal', 'large', 'larger'].includes(saved?.size)) messageSize.value = saved.size;
      if (Number.isFinite(saved?.volume)) master.valueAsNumber = saved.volume;
    } catch { /* Keep defaults if local storage is unavailable or malformed. */ }
    chatNoise.checked = noise.checked;
    log.dataset.size = messageSize.value;
    el('voice-percent').textContent = master.value + '%';
  }
  loadPreferences();

  function changeSize() {
    const tail = log.scrollHeight - log.scrollTop - log.clientHeight < 32;
    log.dataset.size = messageSize.value;
    if (tail) log.scrollTop = log.scrollHeight;
  }

  function changeVolume() {
    el('voice-percent').textContent = master.value + '%';
    for (const seat of playback.keys()) updateGain(seat);
    refresh();
  }

  autoOpen.onchange = () => savePreferences();
  showUnread.onchange = () => { refresh(); savePreferences(); };
  messageSize.onchange = () => { changeSize(); savePreferences(); };
  master.oninput = changeVolume;
  master.onchange = () => savePreferences();

  el('chat-reset').onclick = () => {
    autoOpen.checked = autoOpen.defaultChecked;
    showUnread.checked = showUnread.defaultChecked;
    messageSize.selectedIndex = 0;
    master.value = master.defaultValue;
    changeSize();
    changeVolume();
    void applyNoise(noise.defaultChecked);
    savePreferences(true);
  };

  function micOptions() {
    return { channelCount: 1, echoCancellation: true, noiseSuppression: noise.checked, autoGainControl: true };
  }
  noise.onchange = chatNoise.onchange = event => {
    void applyNoise(event.target.checked);
    savePreferences();
  };
  async function applyNoise(enabled) {
    noise.checked = chatNoise.checked = enabled;
    capture?.port.postMessage({ noiseSuppression: noise.checked });
    const track = stream?.getAudioTracks()[0];
    if (!track) return;
    try {
      await track.applyConstraints(micOptions());
    } catch {
      if (track.readyState === 'live') notice('软件降噪已切换，设备的降噪设置将在下次开麦时更新。');
    }
  }

  function refreshPeers() {
    for (const button of document.querySelectorAll('#peers .peer-more')) {
      const mask = filters.get(Number(button.dataset.seat)) || 0;
      const manage = button.dataset.manage === 'true';
      button.disabled = !ready && !manage;
      button.classList.toggle('filtered', !!mask);
      button.title = (manage ? '成员权限 · ' : '') +
        ['音量与屏蔽设置', '已屏蔽聊天消息', '已屏蔽语音', '已屏蔽聊天消息和语音'][mask];
    }
    if (options.open) {
      el('friend-mute').disabled = el('friend-block').disabled = el('friend-reset').disabled = !ready;
      el('friend-volume').disabled = !ready || blocked(selected);
    }
  }

  function syncPreferences() {
    if (!options.open) return;
    const flags = filters.get(selected) || 0;
    el('friend-title').textContent = nameFor(selected) + (options.dataset.peerId ? '' : ' 的聊天设置');
    el('friend-mute').checked = !!(flags & 2);
    el('friend-block').checked = !!(flags & 1);
    const range = el('friend-volume');
    range.value = volumes.get(selected) ?? 100;
    range.disabled = !ready || !!(flags & 2);
    el('friend-percent').textContent = range.value + '%';
  }

  function preferences(seat, peerId = '') {
    if (peerId) {
      if (peers.get(seat)?.id !== peerId) return;
    } else if (!ready || seat === self || (!peers.has(seat) && !members.has(seat))) return;
    selected = seat;
    options.dataset.peerId = peerId;
    el('peer-tabs').hidden = !peerId;
    el('friend-seat').hidden = !peerId || !peers.get(seat)?.nickname;
    el('friend-seat').textContent = '成员 ' + seat;
    el(peerId ? 'peer-permissions-tab' : 'peer-local-tab').click();
    options.showModal();
    syncPreferences();
    refreshPeers();
  }

  function updateGain(seat) {
    const track = playback.get(seat);
    const gain = gainFor(seat);
    if (!gain) silence(seat);
    else if (track && context) track.output.gain.setTargetAtTime(gain, context.currentTime, .012);
  }

  function applyVolume(seat, percent) {
    volumes.set(seat, percent);
    updateGain(seat);
    syncPreferences();
    refreshWaves();
  }

  function updateFilters() {
    const flags = (el('friend-block').checked ? 1 : 0) | (el('friend-mute').checked ? 2 : 0);
    if (!send(FILTER, [selected, flags])) syncPreferences();
  }
  el('friend-mute').onchange = el('friend-block').onchange = updateFilters;
  el('friend-volume').oninput = event => applyVolume(selected, Number(event.target.value));
  el('friend-reset').onclick = () => {
    applyVolume(selected, 100);
    send(FILTER, [selected, 0]);
  };
  el('deafen').onclick = () => {
    deaf = !deaf;
    if (deaf) for (const seat of members.keys()) if (seat !== self) silence(seat);
    refresh();
  };

  // Each column holds the peak of a 50 ms window from one participant's PCM.
  // Never derive a remote player's display from the combined speaker output.
  function measure(seat, peak) {
    const wave = waves.get(seat);
    if (wave && !quiet(seat)) wave.peak = Math.max(wave.peak, peak);
  }

  function paint(wave, seat, now) {
    const member = members.get(seat);
    if (!member) return;
    const silent = quiet(seat) || member.mode !== SPEAK;
    if (preview && !silent) {
      const t = now / 1000 + seat * 1.31;
      wave.peak = Math.sin(t * 2.5) > -.63 ? 800 + 19000 * Math.pow(Math.sin(11 * t) * Math.cos(3 * t), 2) : 0;
    }
    if (silent) {
      wave.samples.fill(0);
      wave.last = 0;
    } else {
      if (wave.peak > 600) wave.last = now;
      wave.samples.copyWithin(0, 1);
      wave.samples[wave.samples.length - 1] = Math.min(14, Math.round(14 * Math.sqrt(wave.peak / 19000)));
    }
    wave.peak = 0;
    const talking = wave.last > 0 && now - wave.last < 330;
    const status = seat !== self && blocked(seat) ? '已屏蔽' : quiet(seat) ? '已静音' :
      member.mode !== SPEAK ? '仅听' : talking ? '正在说话' : '已开麦';
    if (wave.status.textContent !== status) {
      wave.status.textContent = status;
      wave.row.classList.toggle('speaking', talking);
    }
    const path = wave.samples.some(value => value)
      ? wave.samples.map((v, i) => 'M' + (i * 4 + 2) + ' ' + (16 - v) + 'v' + (v * 2 || .1)).join('')
      : 'M2 16H102';
    if (wave.path.getAttribute('d') !== path) wave.path.setAttribute('d', path);
  }

  function refreshWaves() {
    const list = el('voice-list');
    list.hidden = !inCall || panel.hidden;
    for (const [seat, wave] of waves) {
      if (list.hidden || !members.has(seat)) {
        wave.row.remove();
        waves.delete(seat);
      }
    }
    if (list.hidden) {
      clearInterval(timer);
      timer = null;
      return;
    }
    for (const [seat, member] of members) {
      let wave = waves.get(seat);
      if (!wave) {
        const row = el('voice-person').content.firstElementChild.cloneNode(true);
        row.dataset.seat = seat;
        row.dataset.tone = seat === self ? '0' : String(1 + ((seat - (seat > self ? 2 : 1)) % 3));
        const name = row.querySelector('bdi');
        name.textContent = name.title = member.name;
        row.querySelector('.voice-avatar').textContent = Array.from(member.name)[0] || '友';
        const button = row.querySelector('button');
        button.hidden = seat === self;
        button.title = member.name + ' 的音量与屏蔽设置';
        button.setAttribute('aria-label', button.title);
        button.onclick = () => preferences(seat);
        if (seat === self) list.prepend(row);
        else list.append(row);
        wave = { row, status: row.querySelector('.voice-state'), path: row.querySelector('.waveform path'),
          samples: Array(26).fill(0), peak: 0, last: 0 };
        waves.set(seat, wave);
        paint(wave, seat, performance.now());
      }
      wave.row.classList.toggle('silent', quiet(seat));
      if (quiet(seat) || member.mode !== SPEAK) paint(wave, seat, performance.now());
    }
    el('voice-count').textContent = members.size;
    if (!timer) timer = setInterval(() => {
      if (document.hidden) return;
      const now = performance.now();
      for (const [seat, wave] of waves) paint(wave, seat, now);
    }, 50);
  }

  function silence(seat) {
    const play = playback.get(seat);
    if (play) {
      play.output.disconnect();
      for (const node of play.nodes) node.stop();
    }
    playback.delete(seat);
    const wave = waves.get(seat);
    if (wave) {
      wave.peak = wave.last = 0;
      wave.samples.fill(0);
    }
  }

  function play(seat, bytes) {
    if (!context || !inCall || quiet(seat) || members.get(seat)?.mode !== SPEAK || bytes.length !== 642) return;
    const pcm = new Int16Array(bytes.buffer, 2, 320);
    let track = playback.get(seat);
    if (!track) {
      const output = context.createGain();
      output.gain.value = gainFor(seat);
      output.connect(context.destination);
      track = { next: 0, nodes: new Set(), output };
    }
    const now = context.currentTime;
    if (track.next > now + 0.18) return;
    if (track.next < now + 0.003) track.next = now + 0.055;
    const buffer = context.createBuffer(1, pcm.length, 16000);
    const out = buffer.getChannelData(0);
    let peak = 0;
    for (let i = 0; i < pcm.length; i++) {
      out[i] = pcm[i] / 32768;
      peak = Math.max(peak, Math.abs(pcm[i]));
    }
    measure(seat, peak);
    const node = context.createBufferSource();
    node.buffer = buffer;
    node.connect(track.output);
    node.onended = () => track.nodes.delete(node);
    track.nodes.add(node);
    node.start(track.next);
    track.next += buffer.duration;
    playback.set(seat, track);
  }

  function receive(bytes) {
    const [kind, seat, size] = bytes;
    if (kind === 0) {
      self = seat;
      intro = size;
      filters.clear();
      ready = true;
      clearMessages();
      notice();
      refresh();
      return;
    }
    if (kind === AUDIO) { play(seat, bytes); return; }
    if (kind === FILTER) {
      if (size) filters.set(seat, size);
      else filters.delete(seat);
      if (size & 2) silence(seat);
      syncPreferences();
      refresh();
      return;
    }
    if (kind === CLEAR) {
      clearMessages();
      unread = 0;
      intro = 0;
      refresh();
      return;
    }
    if (kind === 6) {
      // A revocation can arrive during microphone permission prompts or between status polls.
      if (seat === 4) { setPermissions(false, canJoin); return; }
      if (seat === 5) { setPermissions(canWrite, false); return; }
      if (seat === 2 || (seat === 3 && inCall && !members.has(self))) endCall(false);
      notice(seat === 2 ? '已在另一个窗口加入语音。' :
        seat === 3 ? '发送太快，请稍后再试。' :
        seat === 7 ? '图片未发送，其他图片或传输任务仍在处理，请稍后再试。' :
        seat === 8 ? '房主版本暂不支持聊天图片，可通过文件传输发送。' : '消息无效，请检查内容。');
      return;
    }
    const name = seat === self ? '我' : decode.decode(bytes.subarray(3, 3 + size)) ||
      (seat === 1 ? '房主' : '成员 ' + seat);
    if (kind === CHAT || kind === IMAGE) {
      const body = bytes.subarray(3 + size);
      const content = kind === IMAGE ? new Blob([body], { type: 'image/jpeg' }) : decode.decode(body);
      addMessage(seat, name, content, intro > 0);
      if (intro) intro--;
      return;
    }
    if (kind !== SPEAK) silence(seat);
    if (kind === LEAVE) members.delete(seat);
    else members.set(seat, { name, mode: kind });
    refresh();
  }

  function send(kind, data = new Uint8Array()) {
    if (!ready || ((kind === CHAT || kind === IMAGE) && !canWrite) ||
        (kind === IMAGE && !canSendImage) || (!canJoin && [LISTEN, SPEAK, AUDIO].includes(kind))) return false;
    if (preview) {
      if (kind === FILTER || kind === CLEAR) receive([kind, ...data]);
      else if (kind === CHAT) addMessage(self, '我', decode.decode(data));
      else if (kind === IMAGE) addMessage(self, '我', new Blob([data], { type: 'image/jpeg' }));
      else if (kind !== AUDIO) receive(new Uint8Array([kind, self, 0]));
      return true;
    }
    if (socket?.readyState !== WebSocket.OPEN ||
        (kind === AUDIO && socket.bufferedAmount > 5120) ||
        (kind === IMAGE && socket.bufferedAmount > maxImageBytes)) return false;
    const frame = new Uint8Array(1 + data.length);
    frame[0] = kind;
    frame.set(data, 1);
    socket.send(frame);
    return true;
  }

  function stopMic() {
    attempt++;
    pendingMic = false;
    if (capture) {
      capture.port.onmessage = null;
      capture.port.close();
      capture.disconnect();
      capture = null;
    }
    source?.disconnect();
    source = null;
    if (stream) for (const track of stream.getTracks()) track.stop();
    stream = null;
    silence(self);
  }

  function endCall(announce = true) {
    if (announce && inCall) send(LEAVE);
    joining = inCall = deaf = false;
    stopMic();
    for (const seat of playback.keys()) silence(seat);
    context?.close().catch(() => {});
    context = null;
    loaded = false;
    members.delete(self);
    notice();
    refresh();
  }

  function setPermissions(write, voice) {
    if (canWrite === write && canJoin === voice) return;
    canWrite = write;
    canJoin = voice;
    input.placeholder = write ? '和房间里的朋友聊聊，可粘贴图片' : '暂时无法发言';
    if (!write) showEmoji(false);
    if (!voice && (joining || inCall)) endCall(false);
    else refresh();
  }

  async function join() {
    if (joining || inCall || !ready || !canJoin) return;
    joining = true;
    notice();
    refresh();
    const id = ++attempt;
    try {
      if (!preview) {
        context = new AudioContext({ sampleRate: 16000, latencyHint: 'interactive' });
        await context.resume();
      }
      if (id !== attempt) return;
      joining = false;
      inCall = true;
      if (!send(LISTEN)) throw new Error();
      refresh();
    } catch {
      if (id !== attempt) return;
      endCall(false);
      notice('无法播放语音，请检查扬声器后重试。');
    }
  }

  async function toggleMic() {
    if (!inCall || pendingMic) return;
    if (stream) {
      stopMic();
      send(LISTEN);
      refresh();
      return;
    }
    if (preview) {
      send(members.get(self)?.mode === SPEAK ? LISTEN : SPEAK);
      return;
    }
    const id = ++attempt;
    pendingMic = true;
    refresh();
    notice();
    try {
      if (!loaded) {
        await context.audioWorklet.addModule('/voice.js');
        if (id !== attempt) return;
        loaded = true;
      }
      const media = await navigator.mediaDevices.getUserMedia({ audio: micOptions(), video: false });
      if (id !== attempt) { media.getTracks().forEach(t => t.stop()); return; }
      stream = media;
      source = context.createMediaStreamSource(media);
      capture = new AudioWorkletNode(context, 'room-capture', {
        numberOfOutputs: 0, processorOptions: { noiseSuppression: noise.checked }
      });
      let fade = 0;
      capture.port.onmessage = event => {
        if (id !== attempt || !inCall || !stream) return;
        let peak = 0;
        for (const sample of new Int16Array(event.data)) peak = Math.max(peak, Math.abs(sample));
        measure(self, peak);
        // Keep the ends of words, but don't fill a quiet room with continuous silent frames.
        if (peak > 36) fade = 20;
        else if (fade > 0) fade--;
        else return;
        send(AUDIO, new Uint8Array(event.data));
      };
      media.getAudioTracks()[0].onended = () => {
        if (id !== attempt) return;
        stopMic();
        send(LISTEN);
        notice('麦克风已断开，仍可听语音。');
        refresh();
      };
      if (!send(SPEAK)) throw new Error();
      source.connect(capture);
      pendingMic = false;
      refresh();
    } catch (error) {
      if (id !== attempt) return;
      stopMic();
      send(LISTEN);
      notice(error.name === 'NotAllowedError' ? '未获麦克风权限，仍可听语音。请允许访问后再开麦。' :
        '无法使用麦克风，仍可听语音。请检查输入设备后重试。');
      refresh();
    }
  }

  function connect(token) {
    if (!running) return;
    const ws = socket = new WebSocket('ws://' + location.host + '/api/talk', 'br-' + token);
    ws.binaryType = 'arraybuffer';
    ws.onmessage = event => { if (socket === ws) receive(new Uint8Array(event.data)); };
    ws.onclose = () => {
      if (socket !== ws) return;
      ready = false;
      members.clear();
      if (!options.dataset.peerId) options.close();
      el('clear-chat').close();
      endCall(false);
      notice('聊天连接中断，正在重连。');
      retry = setTimeout(() => connect(token), 1800);
    };
  }

  function open(data, token, demo) {
    const next = new Map(data.peers.filter(person => !person.pending)
      .map(person => [Number(person.ip.split('.').pop()), person]));
    for (const [seat, person] of peers) {
      if (next.get(seat)?.id === person.id) continue;
      if (selected === seat) options.close();
      volumes.delete(seat);
      filters.delete(seat);
      if (demo) members.delete(seat);
    }
    peers = next;
    const hosting = data.phase === 'hosting';
    const supportsImages = demo || data.chatImages === true;
    if (canSendImage !== supportsImages) {
      canSendImage = supportsImages;
      refresh();
    }
    setPermissions(hosting || data.memberTextAllowed !== false, hosting || data.memberVoiceAllowed !== false);
    if (demo && hosting) {
      for (const seat of members.keys()) {
        if (seat !== 1 && (data.memberVoiceAllowed === false || peers.get(seat)?.voiceAllowed === false)) members.delete(seat);
      }
      refresh();
    }
    if (running) {
      refreshPeers();
      return;
    }
    running = true;
    preview = demo;
    if (autoOpen.checked) showView('chat');
    if (!demo) { connect(token); return; }
    const me = Number(data.ip.split('.').pop());
    receive([0, me, 0]);
    const seats = [...peers.keys()];
    if (seats.length) {
      addMessage(seats[0], nameFor(seats[0]), '大家准备好了吗？我去建游戏。');
      for (const [i, seat] of seats.entries()) {
        if (seat !== 1 && (data.memberVoiceAllowed === false || peers.get(seat)?.voiceAllowed === false)) continue;
        members.set(seat, { name: nameFor(seat), mode: i % 3 === 2 ? LISTEN : SPEAK });
      }
    }
    if (data.demoVoice) {
      if (canJoin && canWrite && seats.length > 1) {
        addMessage(seats[1], nameFor(seats[1]), '我进来了，能听见我吗？');
        addMessage(me, '我', '听得很清楚，开一局吧！');
      }
      showView('chat');
      void join();
    }
    refresh();
  }

  function close() {
    running = ready = false;
    clearTimeout(retry);
    clearTimeout(resetTimer);
    el('chat-restored').textContent = '';
    const old = socket;
    socket = null;
    old?.close();
    members.clear();
    endCall(false);
    options.close();
    el('clear-chat').close();
    volumes.clear();
    filters.clear();
    peers.clear();
    selected = null;
    intro = unread = 0;
    input.value = '';
    setPermissions(true, true);
    canSendImage = false;
    clearDraftImage();
    clearMessages();
    showView('members');
  }

  function showEmoji(open) {
    emoji.hidden = !open;
    el('emoji-toggle').setAttribute('aria-expanded', String(open));
  }
  el('emoji-toggle').onclick = () => showEmoji(emoji.hidden);
  for (const symbol of ['😀', '😂', '👍', '👌', '🎮', '🎉', '❤️', '🤝', '😅', '🤔', '😭', '🔥']) {
    const button = document.createElement('button');
    button.type = 'button';
    button.textContent = symbol;
    button.onclick = () => {
      const room = input.maxLength - input.value.length + input.selectionEnd - input.selectionStart;
      if (room >= symbol.length) input.setRangeText(symbol, input.selectionStart, input.selectionEnd, 'end');
      showEmoji(false);
      input.focus();
      refresh();
    };
    emoji.append(button);
  }
  el('chat-panel').onkeydown = event => {
    if (event.key === 'Escape' && !emoji.hidden) {
      showEmoji(false);
      el('emoji-toggle').focus();
    }
  };
  el('chat-clear').onclick = () => el('clear-chat').showModal();
  el('chat-confirm').onclick = () => send(CLEAR);
  for (const [view, { button }] of Object.entries(views)) {
    button.onclick = () => showView(view);
  }
  function setDraftImage(draft) {
    if (imageDraft) URL.revokeObjectURL(imageDraft.url);
    imageDraft = draft;
    const thumbnail = el('chat-attachment-image');
    if (draft) thumbnail.src = draft.url;
    else thumbnail.removeAttribute('src');
    el('chat-attachment').hidden = !draft;
    refresh();
  }

  function clearDraftImage() {
    imageRevision++;
    preparingImage = false;
    setDraftImage(null);
  }

  async function encodeClipboardImage(file) {
    const bitmap = await createImageBitmap(file);
    try {
      const canvas = document.createElement('canvas');
      const ctx = canvas.getContext('2d', { alpha: false });
      if (!ctx) throw new Error('无法准备图片。');
      for (const [edge, quality] of [[1600, .86], [1600, .66], [1200, .7], [900, .64], [640, .56]]) {
        const scale = Math.min(1, edge / Math.max(bitmap.width, bitmap.height));
        canvas.width = Math.max(1, Math.round(bitmap.width * scale));
        canvas.height = Math.max(1, Math.round(bitmap.height * scale));
        ctx.fillStyle = '#fff';
        ctx.fillRect(0, 0, canvas.width, canvas.height);
        ctx.drawImage(bitmap, 0, 0, canvas.width, canvas.height);
        const compressed = await new Promise(resolve => canvas.toBlob(resolve, 'image/jpeg', quality));
        if (compressed?.type === 'image/jpeg' && compressed.size <= maxImageBytes) return compressed;
      }
      throw new Error('图片太大，请裁剪后再粘贴。');
    } finally {
      bitmap.close();
    }
  }

  input.addEventListener('paste', async event => {
    const clipboard = event.clipboardData;
    if (!clipboard) return;
    const file = Array.from(clipboard.files).find(file => file.type.startsWith('image/')) ??
      Array.from(clipboard.items).find(item => item.kind === 'file' && item.type.startsWith('image/'))?.getAsFile();
    if (!file) return;
    event.preventDefault();
    if (!ready || !canWrite) return;
    if (!canSendImage) {
      notice('房主版本暂不支持聊天图片，可通过文件传输发送。');
      return;
    }
    if (file.size > maxClipboardBytes) {
      notice('粘贴的图片不能超过 20 MB，请裁剪后再试。');
      return;
    }
    const revision = ++imageRevision;
    preparingImage = true;
    notice('正在准备图片…');
    refresh();
    try {
      const compressed = await encodeClipboardImage(file);
      const bytes = new Uint8Array(await compressed.arrayBuffer());
      if (revision !== imageRevision) return;
      if (canWrite && canSendImage) setDraftImage({ bytes, url: URL.createObjectURL(compressed) });
      notice();
    } catch (error) {
      if (revision === imageRevision) notice(error.message || '无法读取粘贴的图片。');
    } finally {
      if (revision === imageRevision) {
        preparingImage = false;
        refresh();
      }
    }
  });

  el('chat-attachment-remove').onclick = () => {
    clearDraftImage();
    notice();
    input.focus();
  };
  input.oninput = refresh;
  el('chat-form').onsubmit = event => {
    event.preventDefault();
    if (preparingImage || input.disabled) return;
    if (imageDraft && canSendImage) {
      if (!send(IMAGE, imageDraft.bytes)) {
        notice('聊天连接或发送队列繁忙，请稍后再发。');
        return;
      }
      clearDraftImage();
    }
    const message = input.value.trim();
    if (message && send(CHAT, text.encode(message))) input.value = '';
    showEmoji(false);
    input.focus();
    refresh();
  };
  el('voice-join').onclick = join;
  el('mic-toggle').onclick = toggleMic;
  el('voice-leave').onclick = () => endCall();
  window.addEventListener('pagehide', close);
  return { open, close, preferences, showView };
})();
