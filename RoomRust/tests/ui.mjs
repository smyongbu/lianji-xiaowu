import { spawn } from 'node:child_process';
import { once } from 'node:events';
import { existsSync } from 'node:fs';
import { mkdir, mkdtemp, readFile, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { setTimeout as delay } from 'node:timers/promises';



const url = new URL(process.env.BRIDGEROOM_PREVIEW_URL || 'http://127.0.0.1:17900/#demo');
const executable = [
  process.env.EDGE_PATH,
  ...[process.env['ProgramFiles(x86)'], process.env.ProgramFiles, process.env.LOCALAPPDATA]
    .filter(Boolean).map(dir => join(dir, 'Microsoft', 'Edge', 'Application', 'msedge.exe'))
].find(file => file && existsSync(file));
if (!executable) throw Error('Edge not found. Set EDGE_PATH.');
const profile = await mkdtemp(join(tmpdir(), 'bridge-ui-review-'));
const edge = spawn(executable, [
  '--headless=new', '--remote-debugging-port=0', '--user-data-dir=' + profile,
  '--disable-gpu', '--no-first-run', '--disable-background-networking',
  '--disable-default-apps', '--disable-sync', '--no-default-browser-check',
  '--mute-audio', 'about:blank'
], { windowsHide: true, stdio: 'ignore' });
let edgeError;
edge.once('error', error => { edgeError = error; });
let socket, seq = 0, active = 'startup', failures = 0;
const pending = new Map();
function fail(message) {
  failures++;
  console.error('[' + active + '] ERROR', message);
}
async function connect() {
  let port;
  for (let i = 0; i < 150; ++i) {
    if (edgeError) throw edgeError;
    // On Windows the launcher can exit successfully after handing off to a non-elevated process.
    if (edge.exitCode !== null && edge.exitCode !== 0) throw Error('Headless Edge exited with code ' + edge.exitCode);
    try {
      const content = await readFile(join(profile, 'DevToolsActivePort'), 'utf8');
      port = Number(content.split('\n')[0].trim());
    } catch {}
    if (port) break;
    await delay(100);
  }
  if (!port) throw Error('Timed out waiting for headless Edge.');
  const tabs = await (await fetch('http://127.0.0.1:' + port + '/json/list')).json();
  const tab = tabs.find(page => page.type === 'page' && page.url === 'about:blank') ||
              tabs.find(page => page.type === 'page');
  if (!tab) throw Error('Headless Edge has no page.');
  socket = new WebSocket(tab.webSocketDebuggerUrl);
  await once(socket, 'open');
  socket.addEventListener('message', event => {
    const { id, result, error, method, params } = JSON.parse(event.data);
    if (pending.has(id)) {
      const request = pending.get(id);
      pending.delete(id);
      clearTimeout(request.timer);
      if (error) request.reject(Error(error.message));
      else request.resolve(result);
    } else if (method === 'Runtime.exceptionThrown') {
      const detail = params.exceptionDetails;
      fail(detail.exception?.description || detail.text);
    } else if (method === 'Runtime.consoleAPICalled' && params.type === 'error') {
      fail(params.args.map(item => item.value ?? item.description).join(' '));
    } else if (method === 'Network.responseReceived' && params.response.status >= 400) {
      fail(params.response.status + ' ' + params.response.url);
    } else if (method === 'Network.loadingFailed' && !params.canceled) {
      fail(params.type + ' ' + params.errorText);
    }
  });
}
function cdp(method, params = {}) {
  const id = ++seq;
  return new Promise((resolve, reject) => {
    const timer = setTimeout(() => {
      pending.delete(id);
      reject(Error('CDP timeout: ' + method));
    }, 20000);
    pending.set(id, { resolve, reject, timer });
    socket.send(JSON.stringify({ id, method, params }));
  });
}
async function evaluate(expression) {
  const result = await cdp('Runtime.evaluate', { expression, awaitPromise: true, returnByValue: true });
  if (result.exceptionDetails) {
    throw Error(result.exceptionDetails.exception?.description || result.exceptionDetails.text);
  }
  return result.result.value;
}
async function waitUntil(condition) {
  for (let i = 0; i < 80; ++i) {
    if (await evaluate(condition)) return;
    await delay(100);
  }
  throw Error('Timed out: ' + condition);
}
function runInPage(fn, ...args) {
  return evaluate('(' + fn.toString() + ')(...' + JSON.stringify(args) + ')');
}
const click = selector => runInPage(sel => {
  const button = document.querySelector(sel);
  if (!button || button.disabled) throw Error('Missing or disabled ' + sel);
  button.click();
}, selector);
async function size(width, height) {
  await cdp('Emulation.setDeviceMetricsOverride', {width, height, deviceScaleFactor: 1, mobile: false});
  await evaluate('window.scrollTo(0,0)');
}
async function scene(value) {
  await runInPage(v => {
    const picker = document.getElementById('scene');
    if (![...picker.options].some(option => option.value === v)) {
      document.querySelector('#demo-role button[aria-pressed=false]').click();
    }
    picker.value = v;
    if (picker.value !== v) throw Error('Unavailable scene ' + v);
    picker.dispatchEvent(new Event('change', {bubbles: true}));
    window.scrollTo(0, 0);
    document.getElementById('home').scrollTop = 0;
  }, value);
}
try {
  await connect();
  await Promise.all(['Runtime.enable','Page.enable','Network.enable'].map(method=>cdp(method)));
  await size(1200,842);
  await cdp('Page.navigate',{url:url.href});
  await waitUntil('document.readyState === "complete" && document.querySelector("#scene")?.value === "home" && document.querySelector("#create")?.disabled === false && !document.querySelector("#demo-tools").hidden');
  for (const width of [1200,350]) {
    await size(width,842);
    const ok = await runInPage(() => {
      const box = id => document.getElementById(id).getBoundingClientRect();
      const bar=box('window-bar'), picker=box('theme-picker'), min=box('minimize');
      return picker.top>=bar.top && picker.bottom<=bar.bottom && picker.right<min.left;
    });
    if (!ok) fail('Titlebar placement at '+width);
  }
  await size(1200,842);
  const choose = theme => click('[data-theme-choice='+theme+']');
  async function checkIPv6Help(selector, expected = 'setup-policy') {
    if (!await runInPage(sel => document.querySelector(sel).getClientRects().length > 0, selector)) {
      fail('IPv6 help is hidden at ' + selector);
    }
    await click(selector);
    await waitUntil('document.querySelector("#ipv6-guide").open');
    if (!await runInPage(id => document.activeElement === document.querySelector('#' + id + ' h3'), expected)) {
      fail('Wrong IPv6 guide step at ' + selector);
    }
    if (expected === 'setup-host') {
      await waitUntil('document.querySelector(".setup-firewall img").naturalWidth > 0');
    }
    await click('#setup-back');
    await waitUntil('!document.querySelector("#ipv6-guide").open');
  }
  active = 'help-videos';
  for (const [theme, width] of [['dark', 1200], ['light', 531], ['dark', 489], ['light', 350]]) {
    await choose(theme);
    await size(width, 842);
    await click('#help');
    await waitUntil('[...document.querySelectorAll("#guide a img")].filter(img => img.complete && img.naturalWidth > 0).length === 2');
    const links = await runInPage(() => {
      const guide = document.querySelector('#guide');
      if (!guide.open || guide.querySelector('details') || guide.scrollWidth > guide.clientWidth) return [];
      const videos = [...guide.querySelectorAll('.help-videos a')];
      const [first, second] = videos.map(link => link.getBoundingClientRect());
      if (!second || (innerWidth > 530 ? second.left < first.right : second.top < first.bottom)) return [];
      return videos.filter(link =>
        link.getBoundingClientRect().width > 0 &&
        link.target === '_blank' && link.relList.contains('noopener') &&
        link.relList.contains('noreferrer')
      ).map(link => {
        const title = link.querySelector('.help-video-title');
        const cover = link.querySelector('img');
        if (!cover || !title || title.scrollWidth > title.clientWidth) return [];
        const imageBox = cover.getBoundingClientRect();
        const titleBox = title.getBoundingClientRect();
        if (imageBox.right > titleBox.left && imageBox.bottom > titleBox.top) return [];
        return [link.href, title.textContent.trim(), cover.getAttribute('src')];
      });
    });
    if (links.length !== 2 ||
        links[0][0] !== 'https://www.bilibili.com/video/BV1MsUyzyEJS/' ||
        links[0][1] !== '联机小屋介绍视频' ||
        links[0][2] !== '/help-bridge-room.webp' ||
        links[1][0] !== 'https://www.bilibili.com/video/BV1apeGzREHQ/' ||
        links[1][1] !== '开通公网 IPv6 教程' ||
        links[1][2] !== '/help-ipv6.webp') fail('Unexpected help links at ' + width);
    const noteFits = await runInPage(() => {
      const link = document.querySelector('#guide a[href*="BV1apeGzREHQ"]');
      const note = link.querySelector('.help-video-note');
      const title = link.querySelector('.help-video-title');
      return note?.textContent === '房间成员（非房主）看到 1:40 即可。' &&
        note.getBoundingClientRect().top >= title.getBoundingClientRect().bottom &&
        note.clientHeight > 0 && note.scrollWidth <= note.clientWidth;
    });
    if (!noteFits) fail('IPv6 tutorial note missing or clipped at ' + width);
    await waitUntil('document.querySelector("#guide .help-sponsor-code img")?.naturalWidth === 1118');
    const contacts = await runInPage(() => {
      const section = document.querySelector('#guide .help-contact');
      const links = [...section.querySelectorAll('a')];
      const code = section.querySelector('.help-sponsor-code').getBoundingClientRect();
      const numbers = section.querySelector('.help-number').parentElement.getBoundingClientRect();
      return links.length === 1 &&
        links[0].href === 'https://qm.qq.com/q/Q9hFYo4u8S' &&
        code.width >= 135 && code.height === code.width &&
        (code.left >= numbers.right || code.top >= numbers.bottom) &&
        links.every(link => link.target === '_blank' && link.relList.contains('noopener') &&
          link.relList.contains('noreferrer') && link.getBoundingClientRect().width > 0) &&
        [...section.querySelectorAll('.help-number')].every(row => row.scrollWidth <= row.clientWidth);
    });
    if (!contacts) fail('Contact links or layout at ' + width);
    // Keep these checks isolated from the system clipboard.
    await runInPage(() => {
      Object.defineProperty(navigator, 'clipboard', {
        configurable: true,
        value: { async writeText(value) { this.copied = value; } }
      });
    });
    const copyTop = () => evaluate('document.querySelector("#contact-group").getBoundingClientRect().top');
    await evaluate('Promise.all(document.querySelector("#guide").getAnimations().map(animation => animation.finished))');
    const beforeCopy = await copyTop();
    await click('[data-copy="contact-qq"]');
    await waitUntil('navigator.clipboard.copied === "1522903672" && document.querySelector("#contact-status").textContent === "QQ 号已复制"');
    await click('[data-copy="contact-group"]');
    await waitUntil('navigator.clipboard.copied === "1134415941" && document.querySelector("#contact-status").textContent === "群号已复制"');
    if (Math.abs(await copyTop() - beforeCopy) > 1) fail('Copy feedback shifted contacts at ' + width);
    await click('#setup-entry');
    await waitUntil('document.querySelector("#ipv6-guide").open');
    const sectionsVisible = await runInPage(() =>
      [...document.querySelectorAll('.setup-body > section')].every(section => section.getClientRects().length > 0));
    if (!sectionsVisible) fail('IPv6 guide sections must share one scrollable page');
    await click('[aria-controls="setup-diagnosis"]');
    await waitUntil(`document.querySelector('#setup-diagnosis img[src="/ipv6-check.png"]').naturalWidth > 0`);
    const illustrated = await runInPage(async () => {
      const sheet = new Image();
      sheet.src = '/setup-comic.webp';
      await sheet.decode();
      const scenes = [...document.querySelectorAll('#setup-diagnosis .setup-scene')];
      return scenes.length === 2 && scenes.every(scene =>
        scene.clientWidth && scene.clientHeight &&
        getComputedStyle(scene, '::before').backgroundImage.includes(sheet.src));
    });
    if (!illustrated) fail('Missing IPv6 guide artwork at ' + width);
    const diagnosisFits = await runInPage(() => {
      const body = document.querySelector('.setup-body');
      const contacts = document.querySelector('.setup-support');
      const qr = document.querySelector('.setup-scan img').getBoundingClientRect();
      const caption = document.querySelector('.setup-scan figcaption').getBoundingClientRect();
      const pc = document.querySelector('.setup-pc').getBoundingClientRect();
      const provider = document.querySelector('.setup-provider').getBoundingClientRect();
      return contacts.getClientRects().length && body.scrollWidth <= body.clientWidth &&
        caption.left >= qr.right && caption.top < qr.bottom && provider.top >= pc.bottom;
    });
    if (!diagnosisFits) fail('IPv6 diagnosis layout at ' + width);
    await click('#copy-isp');
    await waitUntil('navigator.clipboard.copied === document.querySelector("#isp-request").textContent');
    await click('[aria-controls="setup-host"]');
    await waitUntil('document.activeElement === document.querySelector("#setup-host h3") && document.querySelector(".setup-firewall img").naturalWidth > 0');
    if (!await evaluate('document.querySelector("#setup-host .setup-phone img").naturalWidth > 0 && !document.querySelector("#setup-port")')) {
      fail('Unexpected IPv6 hosting guide content');
    }
    await waitUntil(`document.querySelector('[aria-controls="setup-host"][aria-current="location"]') !== null`);
    const lastChapterAligned = await runInPage(() => {
      const body = document.querySelector('.setup-body');
      const heading = document.querySelector('.setup-body > section:last-child h3');
      const delta = heading.getBoundingClientRect().top - body.getBoundingClientRect().top;
      return document.activeElement === heading && delta >= 0 && delta < 32;
    });
    if (!lastChapterAligned) fail('IPv6 bookmark position at ' + width);
    await waitUntil('document.querySelector("#setup-host .setup-phone img").getClientRects().length > 0 && !document.querySelector("#ipv6-guide details")');
    const hostFits = await runInPage(() => {
      const covers = [...document.querySelectorAll('.setup-xianyu-covers img')];
      if (covers.length !== 2 || !covers.every(img => img.naturalWidth > 0)) return false;
      const [first, second] = covers.map(img => img.getBoundingClientRect());
      return first.right <= second.left && Math.abs(first.top - second.top) < 1 &&
        Math.abs(first.height - second.height) < 1 &&
        [...document.querySelectorAll('#ipv6-guide, .setup-bookmarks, .setup-body')]
          .every(node => node.scrollWidth <= node.clientWidth);
    });
    if (!hostFits) fail('IPv6 hosting instructions at ' + width);
    await runInPage(() => { document.querySelector('.setup-body').scrollTop = 0; });
    await waitUntil(`document.querySelector('[aria-controls="setup-policy"][aria-current="location"]') !== null`);
    await click('#setup-back');
    await waitUntil('!document.querySelector("#ipv6-guide").open && document.querySelector("#guide").open');
    await runInPage(() => { delete navigator.clipboard; });
    await click('#guide [aria-label="关闭帮助"]');
    if (!await evaluate('!document.querySelector("#guide").open')) fail('Help did not close');
  }
  await choose("dark");
  await size(1200, 842);
  async function check(name, theme) {
    await waitUntil('document.querySelector("#home-sky")?.naturalWidth>0 && document.querySelector("#theme-picker [aria-pressed=true]")?.dataset.themeChoice === '+JSON.stringify(theme));
    active = theme + "-" + name;
    await delay(240);
    const result = await runInPage(() => {
      const footer = document.querySelector('footer');
      return [document.documentElement.dataset.theme,document.querySelector('#home-sky').getAttribute('src'),footer.scrollWidth-footer.clientWidth,document.documentElement.scrollWidth-innerWidth];
    });
    console.log(name,...result);
    if (result[0]!==theme || (theme==='light')!==result[1].includes('day') || Math.max(...result.slice(2))>1) fail('Theme/overflow');
  }
  await check('home','dark');
  const manifest = await readFile(new URL('../Cargo.toml', import.meta.url), 'utf8');
  const version = /^version\s*=\s*"([^"]+)"/m.exec(manifest)[1];
  const titleVersion = await evaluate('document.querySelector("#window-title #window-version").textContent');
  if (titleVersion !== 'v' + version) fail('Title-bar version does not match Cargo.toml');
  await choose('light');
  await check('home','light');
  await cdp('Page.reload');
  await delay(400);
  await waitUntil('document.querySelector("#scene")?.value==="home" && !document.querySelector("#create").disabled');
  await check('saved','light');
  for (const theme of ['light','dark']) {
    await choose(theme);
    for (const [id,close] of [['choose-join','join-close'],['avatar-edit','avatar-cancel'],['test-access','access-close']]){
      if (id === 'test-access') {
        await waitUntil('getComputedStyle(document.querySelector("#test-access")).gridColumnStart === "1"');
        await waitUntil('document.querySelector("#ipv6-status").hidden && !document.querySelector("#test-ipv6")');
      }
      await click('#'+id);
      await waitUntil('document.querySelector("dialog[open]")!=null');
      await check(id,theme);
      if (id === 'test-access') {
        await waitUntil('!document.querySelector("#phone-check").hidden && !document.querySelector("#demo-confirm").disabled');
        await click('#demo-confirm');
        await waitUntil('document.querySelector("#access-dialog").dataset.result==="passed" && document.querySelector("#access-result").textContent.includes("通过")');
        if (!await evaluate('document.querySelector("#access-help").hidden')) fail('Help shown after a passed test');
        await scene('check-expired');
        await waitUntil('document.querySelector("#access-dialog").dataset.result==="failed" && !document.querySelector("#access-retry").hidden');
        for (const width of [1187, 350]) {
          await size(width, 829);
          const correct = await runInPage(() => {
            const note = document.querySelector('#access-note');
            const lines = note.clientHeight - parseFloat(getComputedStyle(note).paddingBlockStart)
              - parseFloat(getComputedStyle(note).paddingBlockEnd);
            return Math.round(lines / parseFloat(getComputedStyle(note).lineHeight)) === 3
              && note.textContent.includes('路由器或 Windows 防火墙')
              && !document.querySelector('#access-result').textContent;
          });
          if (!correct) fail('Unexpected host timeout message at width ' + width);
        }
        await checkIPv6Help('#access-help', 'setup-host');
        await waitUntil('document.querySelector("#access-dialog[open]")?.dataset.result === "failed"');
        await size(1200, 842);
        await click('#access-retry');
        await waitUntil('document.querySelector("#access-help").hidden');
        await waitUntil('!document.querySelector("#phone-check").hidden && !document.querySelector("#demo-confirm").disabled');
      }
      await click('#'+close);
    }
    await scene('requests');
    if (!await runInPage(() => {
      const [custom, fallback] = document.querySelectorAll('#pending li');
      const bear = document.querySelector('#avatar-presets [title="棕熊"] .portrait');
      return custom?.querySelector('bdi')?.textContent === '小满' &&
        custom.querySelector('.portrait').style.backgroundColor === bear.style.backgroundColor &&
        custom.querySelector('svg').isEqualNode(bear.querySelector('svg')) &&
        !fallback?.querySelector('.portrait').style.backgroundColor;
    })) fail('Join requests show the selected portrait and keep the default fallback');
    await delay(250);
    await check('room',theme);
    await click('#details');
    await check('settings',theme);
    await click('#files-tab');
    const chooseFolder = value => runInPage(v => {
      const select = document.querySelector('#receive-location');
      select.value = v;
      select.dispatchEvent(new Event('change', {bubbles: true}));
    }, value);
    for (const [value, label] of [['desktop','桌面'], ['downloads','下载'], ['documents','文档']]) {
      await chooseFolder(value);
      await waitUntil('document.querySelector("#receive-path").textContent.startsWith("' + label + ' /")');
    }
    await chooseFolder('custom');
    await waitUntil('document.querySelector("#custom-path").getClientRects().length > 0');
    const typePath = value => runInPage(v => {
      const field = document.querySelector('#custom-path');
      field.value = v;
      field.dispatchEvent(new Event('input'));
    }, value);
    await typePath('invalid');
    await click('#apply-folder');
    if (!await evaluate('document.querySelector("#folder-error").textContent.length > 0')) fail('Reject relative folder');
    const custom = 'D:\\游戏 资料\\接收';
    await typePath(custom);
    await click('#apply-folder');
    await waitUntil('document.querySelector("#receive-path").textContent === ' + JSON.stringify(custom));
    await check('custom-folder',theme);
    if (!await evaluate('document.querySelector("#custom-folder").hidden && !document.querySelector("#folder-preview").hidden')) fail('Display the saved folder only once');
    await click('#edit-folder');
    if (!await evaluate('document.querySelector("#folder-preview").hidden && document.querySelector("#custom-path").value === ' + JSON.stringify(custom))) fail('Edit the saved folder');
    await typePath('D:\\未保存');
    await click('#cancel-folder');
    if (!await evaluate('document.querySelector("#custom-folder").hidden && document.querySelector("#receive-path").textContent === ' + JSON.stringify(custom))) fail('Cancel restores the saved path');
    await click('#edit-folder');
    const longPath = 'D:\\' + '联机小屋\\文件传输\\'.repeat(12) + '接收';
    await typePath(longPath);
    await click('#apply-folder');
    await waitUntil('document.querySelector("#receive-path").textContent === ' + JSON.stringify(longPath));
    for (const w of [1200,710,390,320]) {
      await size(w, 842);
      if (!await runInPage(() => {
        const pane = document.querySelector('#room-settings');
        const path = document.querySelector('#receive-path');
        const controls = [...document.querySelectorAll('#file-options select')].map(el => el.getBoundingClientRect());
        return pane.scrollWidth <= pane.clientWidth + 1 && path.clientWidth > 0 && path.clientWidth < path.scrollWidth &&
          controls.every(control => Math.abs(control.right - controls[0].right) < 1 && Math.abs(control.left - controls[0].left) < 1);
      })) fail('Align folder controls and truncate long paths at ' + w);
      await click('#edit-folder');
      if (!await evaluate('document.querySelector("#room-settings").scrollWidth <= document.querySelector("#room-settings").clientWidth + 1 && document.querySelector("#custom-path").clientWidth > 100')) fail('Folder editor width at ' + w);
      await click('#cancel-folder');
    }
    await size(1200,842);
    await chooseFolder('documents');
    await waitUntil('document.querySelector("#custom-folder").hidden');
    await scene('paused');
    await delay(250);
    await click('#files-toggle');
    await check('files',theme);
    await scene('requests');
    await click('#files-toggle');
    await waitUntil('document.querySelector("#page-title").textContent === "传送列表" && document.querySelector(".file-guide").getClientRects().length > 0');
    await scene('managed-files');
    await waitUntil('document.querySelector(".file-guide").hidden');
    await waitUntil('document.querySelectorAll("#member-file-list li").length === 2');
    if (!await runInPage(() => {
      const rows = [...document.querySelectorAll('#member-file-list li')];
      return ['点对点直连', '房主转发'].every((label, i) =>
        rows[i].querySelector('.file-route').textContent === label &&
        rows[i].querySelector('.file-peer').textContent.includes(' → ') &&
        rows[i].querySelector('.file-speed').textContent === ['1.5 MB/s', '768.0 KB/s'][i] &&
        rows[i].querySelector('progress').value > 0
      );
    })) fail('Host file tasks show the participants, speed, progress and path');
    if (!await runInPage(() => {
      const own = document.querySelector('#file-list [data-id=demo-to-host]');
      const reject = own?.querySelector('[data-action=rejectFile]')?.getBoundingClientRect();
      const accept = own?.querySelector('[data-action=acceptFile]')?.getBoundingClientRect();
      return reject && accept && reject.bottom < accept.top && reject.left === accept.left &&
        reject.width === accept.width && document.querySelector('#transfer-title').getClientRects().length > 0 &&
        own?.querySelector('.file-name').textContent === '比赛录像.zip' &&
        own.querySelector('.file-peer').textContent.includes('来自 桃子') &&
        own.querySelector('[data-action=acceptFile]') &&
        document.querySelector('#file-list [data-id=demo-from-host] .file-peer')?.textContent.includes('发给 阿岚') &&
        !document.querySelector('#new-transfer') &&
        document.querySelectorAll('#member-file-list li').length === 2;
    })) fail('The host can see an incoming request alongside both member transfers');
    await click('#member-file-list li:nth-child(2) button');
    await waitUntil('document.querySelectorAll("#member-file-list li").length === 1');
    if (!await evaluate('document.querySelector("#member-file-list .file-route").textContent === "点对点直连"')) {
      fail('Stopping a relay file preserves the direct task');
    }
    await scene('voice');
    await waitUntil('document.querySelectorAll("#voice-list .voice-person").length===5');
    await check('voice',theme);
    await scene('home');
    await delay(200);
  }
  await click('[data-demo-role=host]');
  await click('[data-demo-role=member]');
  if (!await runInPage(() => document.querySelector('#scene').value === 'member' &&
      !document.querySelector('#scene option[value=managed-files]') &&
      !!document.querySelector('#scene option[value=incoming]'))) fail('Member scenes are filtered');
  await click('[data-demo-role=host]');
  if (!await runInPage(() => document.querySelector('#scene').value === 'requests' &&
      !document.querySelector('#scene option[value=incoming]') &&
      !!document.querySelector('#scene option[value=managed-files]'))) fail('Host scenes are filtered');
  await scene('voice');
  await waitUntil('document.querySelectorAll("#voice-list .voice-person").length===5');
  await evaluate('document.querySelector("#chat-input").value="测试一下"');
  await choose("light");
  if (!await evaluate('document.querySelector("#chat-input").value==="测试一下" && document.querySelectorAll("#voice-list .voice-person").length===5')) fail('state changed');
  for(const w of [710,390,320]){
    await size(w,670);
    await check("voice"+w,'light');
  }
  await size(710,660);
  await scene('waiting');
  await delay(200);
  await check('waiting','light');
  await size(1200,842);
  for (const theme of ['dark','light']){
    await cdp('Page.navigate',{url:new URL('#demo-'+theme, url).href});
    await delay(500);
    await check('link',theme);
    if(!await evaluate('document.querySelector("#scene").value==="home" && !document.querySelector("#demo-tools").hidden')) fail('preview mode');
    await click('#theme-picker [aria-pressed=false]');
    await delay(140);
    if(!await evaluate('location.hash==="#demo-"+document.documentElement.dataset.theme')) fail('URL mismatch');
  }
  active = 'folder-transfer';
  await scene('requests');
  await click('.send-to-peer');
  await runInPage(() => {
    const file = new File(['folder transfer'], 'sample.txt');
    Object.defineProperty(file, 'webkitRelativePath', { value: '项目/子目录/sample.txt' });
    const data = new DataTransfer();
    data.items.add(file);
    const input = document.querySelector('#folder-input');
    input.files = data.files;
    input.dispatchEvent(new Event('change', { bubbles: true }));
  });
  await waitUntil('document.querySelector("#file-selection").textContent.includes("项目.tar") && !document.querySelector("#send-file").disabled');
  await click('#send-file');
  await waitUntil('document.querySelector("#file-list").textContent.includes("项目.tar")');
  console.log('Folder selected and offered as one TAR transfer.');

  active = 'drag-and-drop-transfer';
  const draggedFile = join(profile, 'dragged.txt');
  const draggedFolder = join(profile, 'dragged-folder');
  await writeFile(draggedFile, 'dragged file');
  await mkdir(join(draggedFolder, 'nested'), { recursive: true });
  await writeFile(join(draggedFolder, 'nested', 'sample.txt'), 'dragged folder');
  async function dragToSender(files) {
    const { x, y } = await runInPage(() => {
      const box = document.querySelector('#file-dialog .file-pickers').getBoundingClientRect();
      return { x: Math.floor(box.left + box.width / 2), y: Math.floor(box.top + box.height / 2) };
    });
    const data = { items: [], files, dragOperationsMask: 1 };
    await cdp('Input.dispatchDragEvent', { type: 'dragEnter', x, y, data });
    await cdp('Input.dispatchDragEvent', { type: 'dragOver', x, y, data });
    await waitUntil('document.querySelector("#file-dialog").classList.contains("file-drag-over")');
    await cdp('Input.dispatchDragEvent', { type: 'drop', x, y, data });
  }
  await scene('requests');
  await click('.send-to-peer');
  await dragToSender([draggedFile, draggedFolder]);
  await waitUntil('document.querySelector("#file-selection").textContent.includes("每次请拖入一个")');
  if (!await evaluate('document.querySelector("#send-file").disabled')) fail('Multiple drops enabled sending');
  await dragToSender([draggedFile]);
  await waitUntil('!document.querySelector("#file-dialog").open && document.querySelector("#file-list").textContent.includes("dragged.txt")');
  await click('#members-toggle');
  await click('.send-to-peer');
  await dragToSender([draggedFolder]);
  await waitUntil('!document.querySelector("#file-dialog").open && document.querySelector("#file-list").textContent.includes("dragged-folder.tar")');
  console.log('Dragging files and folders starts one transfer. Multi-file drops are ignored.');

  active = '32-player-room';
  await scene('full');
  await waitUntil('document.querySelector("#peers").children.length === 31');
  if (!await evaluate('document.querySelector("#member-title").textContent.includes("31")'))
    fail('Full room member count does not exclude only the host');
  console.log('32-player preview shows all 31 guests.');

  active = 'expired-join-request';
  await scene('requests');
  for (const action of ['allow', 'deny']) {
    const selector = '#pending button[data-action=' + action + ']';
    await waitUntil('document.querySelector(' + JSON.stringify(selector) + ')?.disabled === false');
    // Simulate expiration after the applicant list was rendered.
    await runInPage(sel => { document.querySelector(sel).dataset.id = 'expired'; }, selector);
    await click(selector);
    await waitUntil('document.querySelector("#feedback").textContent.includes("申请已失效")');
    if (!await evaluate('document.querySelector("#error").hidden')) fail('Expired request shows a persistent error');
    await waitUntil('document.querySelector("#feedback").textContent === ""');
  }
  console.log('Expired approval and rejection notifications cleared.');
  active = 'chat-image-paste';
  await scene('requests');
  await click('#chat-toggle');
  const pasteImage = () => runInPage(async () => {
    const canvas = document.createElement('canvas');
    canvas.width = 48;
    canvas.height = 24;
    const ctx = canvas.getContext('2d');
    ctx.fillStyle = '#7658e4';
    ctx.fillRect(0, 0, 48, 24);
    const png = await new Promise(resolve => canvas.toBlob(resolve, 'image/png'));
    const clipboardData = new DataTransfer();
    clipboardData.items.add(new File([png], 'clipboard.png', { type: 'image/png' }));
    document.querySelector('#chat-input').dispatchEvent(new ClipboardEvent('paste', {
      clipboardData, bubbles: true, cancelable: true
    }));
  });
  await pasteImage();
  await waitUntil('!document.querySelector("#chat-attachment").hidden && !document.querySelector("#chat-send").disabled');
  if (await evaluate('!!document.querySelector("#chat-log .chat-image")')) fail('Pasting sent the image before confirmation');
  await click('#chat-attachment-remove');
  await waitUntil('document.querySelector("#chat-attachment").hidden && document.querySelector("#chat-send").disabled');
  await pasteImage();
  await waitUntil('!document.querySelector("#chat-send").disabled');
  await click('#chat-send');
  await waitUntil('document.querySelector("#chat-attachment").hidden && document.querySelector("#chat-log .chat-image img")?.naturalWidth === 48');
  await click('#chat-log .chat-image');
  await waitUntil('document.querySelector("#chat-image-viewer").open && document.querySelector("#chat-image-full").naturalWidth === 48');
  await cdp('Input.dispatchKeyEvent', {type: 'keyDown', key: 'Escape', code: 'Escape', windowsVirtualKeyCode: 27});
  await cdp('Input.dispatchKeyEvent', {type: 'keyUp', key: 'Escape', code: 'Escape', windowsVirtualKeyCode: 27});
  await waitUntil('!document.querySelector("#chat-image-viewer").open');
  console.log('Clipboard image draft, remove, send and full-image viewer passed.');

  active = 'missing-ipv6-help';
  await scene('no-ipv6');
  await waitUntil('!document.querySelector("#ipv6-status").hidden && document.querySelector("#create").disabled');
  await click('#choose-join');
  await checkIPv6Help('#join-ipv6 button');
  await waitUntil('document.querySelector("#join-dialog").open');
  await click('#join-close');
  await click('#test-access');
  await waitUntil('document.querySelector("#access-dialog").dataset.result === "failed"');
  await checkIPv6Help('#access-help');
  await click('#access-dismiss');
  await click('#help');
  await checkIPv6Help('#setup-entry');
  await click('#guide [aria-label="关闭帮助"]');

  // An empty address is how the backend reports both local-only IPv6 and no IPv6.
  const { identifier } = await cdp('Page.addScriptToEvaluateOnNewDocument', { source: '(' + (() => {
    if (!new URLSearchParams(location.search).has('check-startup-address')) return;
    const fetchLocal = window.fetch;
    window.startupAddress = '';
    window.startupCommands = [];
    window.fetch = async (resource, options) => {
      if (resource === '/api/action') {
        window.startupCommands.push(JSON.parse(options?.body || '{}').action);
      }
      const response = await fetchLocal(resource, options);
      if (resource !== '/api/status' || !response.ok) return response;
      const status = await response.json();
      return new Response(JSON.stringify({ ...status, address: window.startupAddress }));
    };
  }).toString() + ')()' });
  const startup = new URL('/?check-startup-address', url);
  await cdp('Page.navigate', { url: startup.href });
  await waitUntil('!document.querySelector("#ipv6-status").hidden && document.querySelector("#ipv6-status").textContent.includes("未检测到公网 IPv6")');
  for (const width of [1187, 350]) {
    await size(width, 829);
    const placed = await runInPage(() => {
      const card = document.querySelector('#choose-join').getBoundingClientRect();
      const notice = document.querySelector('#ipv6-status').getBoundingClientRect();
      return notice.width > 0 && notice.top > card.bottom &&
        Math.abs(notice.left - card.left) < 1 && Math.abs(notice.right - card.right) < 1;
    });
    if (!placed) fail('IPv6 address notice does not align with Join at ' + width);
  }
  if (await evaluate('!!document.querySelector("dialog[open]")')) fail('IPv6 help opened automatically');
  await checkIPv6Help('#ipv6-status button');
  await click('#ipv6-status button');
  await waitUntil('document.querySelector("#setup-policy h3") === document.activeElement');
  const intro = await evaluate('document.querySelector("#setup-policy").innerText');
  if (!intro.includes('2019 年') || !intro.includes('工信部') || /ipconfig|ncpa\.cpl/i.test(intro)) {
    fail('IPv6 guide should open with the policy, without manual address checks');
  }
  await evaluate('window.startupAddress = "240e::1"');
  await waitUntil('document.querySelector("#ipv6-status").hidden && document.querySelector("#ipv6-guide").open');
  await click('#setup-back');
  await waitUntil('document.querySelector("#join-ipv6").hidden');
  await waitUntil('document.querySelector("#ipv6-status").hidden && !document.querySelector("#create").disabled');
  if (!await evaluate('window.startupCommands.length === 0 && !document.querySelector("dialog[open]")')) {
    fail('The address check should only read local status');
  }
  await cdp('Page.removeScriptToEvaluateOnNewDocument', { identifier });
  console.log('IPv6 startup address check passed without network probe actions.');
} finally {

  if (socket?.readyState === WebSocket.OPEN) {
    socket.send(JSON.stringify({ id: -1, method: 'Browser.close' }));
    await delay(600);
  }
  socket?.close();
  if (edge.exitCode === null && edge.pid) edge.kill();
  await rm(profile, { recursive: true, force: true, maxRetries: 4, retryDelay: 150 })
    .catch(error => console.warn('Temporary profile cleanup:', error.message));
}
process.exitCode = failures ? 1 : 0;


