// node Room/tests/voice-worklet.test.mjs — no hardware or microphone access.
import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import vm from 'node:vm';

let Processor;
const RATE = 16000;
const FRAME = 320;
const source = await readFile(new URL('../www/voice.js', import.meta.url), 'utf8');
vm.runInNewContext(source, {
  AudioWorkletProcessor: class {
    constructor() {
      this.frames = [];
      this.port = { postMessage: (buffer, transfer) => {
        assert.equal(buffer.byteLength, 640);
        assert.equal(transfer[0], buffer);
        this.frames.push(new Int16Array(structuredClone(buffer, { transfer: [buffer] })));
      } };
    }
  },
  registerProcessor(name, impl) {
    assert.equal(name, 'room-capture');
    Processor = impl;
  }
});

const render = (processor, samples) => {
  const start = processor.frames.length;
  for (let i = 0; i < samples.length; i += 128)
    assert.equal(processor.process([[samples.subarray(i, i + 128)]]), true);
  return processor.frames.slice(start).flatMap(frame => Array.from(frame));
};
const pcm = samples => Array.from(Int16Array.from(samples, x => Math.max(-32768, Math.min(32767, Math.round(x * 32768)))));
const rms = x => Math.sqrt(x.reduce((sum, v) => sum + v * v, 0) / x.length);
const gainDb = (out, original) => 20 * Math.log10(rms(out) / rms(original));
const tone = (hz, volume, count) => Float32Array.from({ length: count },
  (_, i) => volume * Math.sin(2 * Math.PI * hz * i / RATE));

const pass = new Processor({ processorOptions: { noiseSuppression: false } });
const raw = tone(115, 1.2, FRAME * 7);
assert.equal(pass.process([]), true);
assert.deepEqual(render(pass, raw.subarray(0, 231)), []);
assert.deepEqual(render(pass, raw.subarray(231)), pcm(raw));
console.log('PASS 320 PCM16 samples, split quanta, raw bypass, clipping');

let seed = 1;
const noise = Float32Array.from({ length: RATE * 4 }, (_, i) => {
  seed = (Math.imul(seed, 1664525) + 1013904223) >>> 0;
  return (seed / 0x80000000 - 1) * (i < RATE * 2 ? 0.003 : 0.011);
});
const active = new Processor();
const quiet = render(active, noise);
const levelChange = [2, 4].map(t => {
  const start = RATE * t - RATE / 2;
  const end = RATE * t;
  return gainDb(quiet.slice(start, end), pcm(noise.subarray(start, end)));
});
assert(levelChange.every(db => Number.isFinite(db) && db < -23));
console.log('PASS steady noise at two levels, output gain (dB)', levelChange.map(x => x.toFixed(1)));

const voice = tone(180, 0.15, RATE);
const speech = render(active, voice);
const attack = gainDb(speech.slice(0, FRAME), pcm(voice.subarray(0, FRAME)));
const sustained = gainDb(speech.slice(-RATE / 2), pcm(voice.subarray(-RATE / 2)));
assert(attack > -2 && sustained > -1.5);
const tail = tone(500, 0.004, FRAME * 30);
const ending = render(active, tail);
assert(gainDb(ending.slice(0, FRAME * 8), pcm(tail.subarray(0, FRAME * 8))) > -1);
assert(gainDb(ending.slice(-FRAME), pcm(tail.subarray(-FRAME))) < -20);
console.log('PASS voiced tone onset and sustain (dB)', attack.toFixed(1), sustained.toFixed(1), 'soft tail preserved');

const low = tone(25, 0.12, RATE);
const filtered = render(active, low);
const bass = gainDb(filtered.slice(-RATE / 2), pcm(low.subarray(-RATE / 2)));
assert(bass < -8 && bass > -12);
active.port.onmessage({ data: { noiseSuppression: false } });
assert.deepEqual(render(active, low), pcm(low));
active.port.onmessage({ data: { noiseSuppression: true } });
assert.deepEqual(render(active, low).slice(-FRAME), filtered.slice(-FRAME));
console.log('PASS low rumble rejection (dB)', bass.toFixed(1), 'live disable and re-enable');
