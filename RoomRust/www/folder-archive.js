// Build a PAX TAR as byte ranges so even a large folder is read one block at a time.
const tarBlockSize = 512;
const tarEncoder = new TextEncoder();
const tarZeros = new Uint8Array(tarBlockSize * 2);

function tarHeader(name, size, type) {
  const header = new Uint8Array(tarBlockSize);
  const write = (offset, text) => header.set(tarEncoder.encode(text), offset);
  write(0, name);
  write(100, type === '5' ? '0000755\0' : '0000644\0');
  write(108, '0000000\0');
  write(116, '0000000\0');
  // PAX carries the actual size when it exceeds the ustar field.
  write(124, (size < 8 ** 11 ? size : 0).toString(8).padStart(11, '0') + '\0');
  write(136, '00000000000\0');
  header.fill(32, 148, 156);
  write(156, type);
  write(257, 'ustar\0' + '00');
  write(148, header.reduce((sum, byte) => sum + byte, 0).toString(8).padStart(6, '0') + '\0 ');
  return header;
}

function tarRecord(key, value) {
  const body = ' ' + key + '=' + value + '\n';
  const bytes = tarEncoder.encode(body).length;
  let length = bytes + 1;
  while (length !== bytes + String(length).length) length = bytes + String(length).length;
  return String(length) + body;
}

function createFolderArchive(root, entries, autoUnpack = true) {
  const segments = [];
  let size = 0;
  const append = source => {
    const length = source instanceof Uint8Array ? source.length : source.size;
    if (!length) return;
    segments.push({ start: size, end: size + length, source });
    size += length;
  };
  const pad = bytes => append(tarZeros.subarray(0, (tarBlockSize - bytes % tarBlockSize) % tarBlockSize));

  const validPart = part => part && part !== '.' && part !== '..' &&
    !/[\\/:\u0000-\u001f\u007f]/u.test(part);
  if (!validPart(root)) throw new Error('文件夹名称无效。');
  const paths = new Map([[root, null]]);
  for (const { path, file } of entries) {
    const parts = path.split('/');
    if (parts[0] !== root || !parts.every(validPart)) {
      throw new Error('文件夹中包含无效路径。');
    }
    for (let count = 1; count < parts.length; count++) {
      const parent = parts.slice(0, count).join('/');
      if (paths.get(parent)) throw new Error('文件夹中存在重名路径。');
      paths.set(parent, null);
    }
    if (paths.has(path) && (file || paths.get(path))) throw new Error('文件夹中存在重名路径。');
    paths.set(path, file || null);
  }

  if (autoUnpack) {
    const marker = tarEncoder.encode(tarRecord('BridgeRoom.folder', 1));
    append(tarHeader('BridgeRoomFolder', marker.length, 'g'));
    append(marker);
    pad(marker.length);
  }

  for (const path of [...paths.keys()].sort()) {
    const file = paths.get(path);
    const length = file?.size || 0;
    const metadata = tarEncoder.encode(tarRecord('path', file ? path : path + '/') +
      tarRecord('size', length));
    append(tarHeader('PaxHeader', metadata.length, 'x'));
    append(metadata);
    pad(metadata.length);
    append(tarHeader('entry', length, file ? '0' : '5'));
    if (file) append(file);
    pad(length);
  }
  append(tarZeros);

  return {
    name: root + '.tar',
    size,
    slice(start, end) {
      let first = 0;
      let next = segments.length;
      while (first < next) {
        const middle = Math.floor((first + next) / 2);
        if (segments[middle].end <= start) first = middle + 1;
        else next = middle;
      }
      const parts = [];
      for (let i = first; i < segments.length && segments[i].start < end; i++) {
        const { start: position, source } = segments[i];
        const from = Math.max(0, start - position);
        const to = end - position;
        parts.push(source instanceof Uint8Array ? source.subarray(from, to) : source.slice(from, to));
      }
      return new Blob(parts);
    }
  };
}
