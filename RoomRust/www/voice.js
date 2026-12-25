// AudioContext supplies 16 kHz mono. Estimate the level over the same 20 ms
// frame we send, so the gate can open on the first syllable without buffering
// another frame. Render quanta can end anywhere within a frame.
const FRAME = 320;
const RATE = 16000;
const POLE = Math.exp(-2 * Math.PI * 75 / RATE);
const ATTACK = 1 - Math.exp(-1 / (RATE * 0.001));
const RELEASE = 1 - Math.exp(-1 / (RATE * 0.055));

class VoiceCapture extends AudioWorkletProcessor {
  constructor(options) {
    super();
    this.enabled = options?.processorOptions?.noiseSuppression !== false;
    this.port.onmessage = ({ data }) => {
      if (typeof data?.noiseSuppression === 'boolean') this.enabled = data.noiseSuppression;
    };
    this.samples = new Float32Array(FRAME);
    this.filtered = new Float32Array(FRAME);
    this.offset = 0;
    this.previous = 0;
    this.high = 0;
    this.noise = 0.003;
    this.gain = 1;
    this.hold = 0;
  }

  sendFrame() {
    let energy = 0;
    for (let i = 0; i < FRAME; i++) {
      const sample = this.samples[i];
      this.high = POLE * this.high + (1 + POLE) * 0.5 * (sample - this.previous);
      this.previous = sample;
      this.filtered[i] = this.high;
      energy += this.high * this.high;
    }

    // Track changes in the quiet background faster than speech. Bound the
    // estimate so a loud voice cannot make the next, quieter speaker inaudible.
    const level = Math.sqrt(energy / FRAME);
    if (level < 0.016) {
      const speed = level < this.noise ? 0.14 : level < this.noise * 1.7 ? 0.08 : 0.018;
      this.noise = Math.max(0.001, Math.min(0.009, this.noise + speed * (level - this.noise)));
    }
    const low = this.noise * 1.35;
    const high = this.noise * 2.2;
    const ratio = Math.max(0, Math.min(1, (level - low) / (high - low)));
    if (level >= high) this.hold = 10;
    else if (this.hold) this.hold--;
    // Keep quiet consonants and short pauses. Ease down to -30 dB, never hard cut.
    const target = this.hold ? 1 : 0.032 + 0.968 * ratio * ratio * (3 - 2 * ratio);
    const speed = target > this.gain ? ATTACK : RELEASE;
    const pcm = new Int16Array(FRAME);
    for (let i = 0; i < FRAME; i++) {
      this.gain += speed * (target - this.gain);
      const value = this.enabled ? this.filtered[i] * this.gain : this.samples[i];
      pcm[i] = Math.max(-32768, Math.min(32767, Math.round(value * 32768)));
    }
    this.port.postMessage(pcm.buffer, [pcm.buffer]);
  }

  process(inputs) {
    const input = inputs[0]?.[0];
    if (!input) return true;
    for (let i = 0; i < input.length; i++) {
      this.samples[this.offset++] = input[i];
      if (this.offset === FRAME) {
        this.sendFrame();
        this.offset = 0;
      }
    }
    return true;
  }
}
registerProcessor('room-capture', VoiceCapture);
