// Runs on the browser's audio thread: makes 16 kHz mono 16-bit samples of whatever the microphone gives,
// so that Dobby never has to read a browser's audio format.
const RATE = 16000;
const BATCH = RATE / 10;
/** How many crossings of zero the filter has on each side: more is sharper and slower. */
const CROSSINGS = 12;

class Microphone extends AudioWorkletProcessor {
  constructor() {
    super();
    this.step = sampleRate / RATE;
    // Everything above 8 kHz goes: it would come back as noise.
    this.cutoff = Math.min(1, RATE / sampleRate) * 0.94;
    this.reach = Math.ceil(CROSSINGS / this.cutoff);
    this.heard = new Float32Array(this.reach * 2 + 4096);
    this.filled = this.reach;
    this.next = this.reach;
    this.weights = this.filter();
    this.batch = new Int16Array(BATCH);
    this.count = 0;
    this.peak = 0;
    this.power = 0;
  }

  /** The weights for 64 places between two samples of the microphone. */
  filter() {
    return Array.from({ length: 65 }, (_, place) => {
      const weights = new Float32Array(this.reach * 2);
      let sum = 0;
      for (let i = 0; i < weights.length; i++) {
        const x = i - this.reach + 1 - place / 64;
        const angle = Math.PI * x * this.cutoff;
        const wave = x === 0 ? 1 : Math.sin(angle) / angle;
        const inside = Math.max(-1, Math.min(1, x / this.reach));
        weights[i] = wave * (0.5 + 0.5 * Math.cos(Math.PI * inside));
        sum += weights[i];
      }
      return weights.map((weight) => weight / sum);
    });
  }

  process([input]) {
    const sound = input[0];
    // Without a microphone there is nothing, not silence.
    if (!sound) return true;
    this.heard.set(sound, this.filled);
    this.filled += sound.length;
    while (this.next + this.reach + 1 < this.filled) {
      this.add();
      this.next += this.step;
    }
    const used = Math.floor(this.next) - this.reach;
    this.heard.copyWithin(0, used, this.filled);
    this.filled -= used;
    this.next -= used;
    return true;
  }

  add() {
    const from = Math.floor(this.next);
    const weights = this.weights[Math.round((this.next - from) * 64)];
    let value = 0;
    for (let i = 0; i < weights.length; i++) {
      value += weights[i] * this.heard[from - this.reach + 1 + i];
    }
    value = Math.max(-1, Math.min(1, value));
    this.batch[this.count++] = Math.round(value * 32767);
    this.peak = Math.max(this.peak, Math.abs(value));
    this.power += value * value;
    if (this.count < BATCH) return;
    const level = Math.sqrt(this.power / BATCH);
    const samples = this.batch;
    // The time is taken here: the page can be late, and while a phone sleeps nothing runs.
    const told = { samples, level, peak: this.peak, until: Date.now() };
    this.port.postMessage(told, [samples.buffer]);
    this.batch = new Int16Array(BATCH);
    this.count = 0;
    this.peak = 0;
    this.power = 0;
  }
}

registerProcessor("microphone", Microphone);
