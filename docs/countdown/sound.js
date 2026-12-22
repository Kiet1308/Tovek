// Synthesized on first opt-in. A slowly beating open fifth, wind and a
// sparse sequence of bells share the launch clock's downbeat.
function createSound() {
  'use strict';
  const audio = new AudioContext();
  const master = audio.createGain();
  master.gain.value = 0;
  master.connect(audio.destination);
  let enabled = false, pause, rising;

  function channel(output, level, pan = 0) {
    const gain = audio.createGain();
    gain.gain.value = level;
    const stereo = audio.createStereoPanner();
    stereo.pan.value = pan;
    gain.connect(stereo).connect(output);
    return gain;
  }
  function voice(output, frequency, at = audio.currentTime) {
    const osc = audio.createOscillator();
    osc.frequency.value = frequency;
    osc.connect(output);
    osc.start(at);
    return osc;
  }
  function breathe(parameter, rate, depth) {
    const mod = audio.createGain();
    mod.gain.value = depth;
    mod.connect(parameter);
    voice(mod, rate);
  }
  for (const [i, hz] of [73.42, 73.6, 110, 146.83, 220.26, 329.63].entries()) {
    const gain = .105 / (1 + .62 * i);
    const part = channel(master, gain, i % 2 ? .55 : -.55);
    breathe(part.gain, .041 + i * .009, gain * .78);
    voice(part, hz);
  }

  const wind = audio.createBufferSource();
  wind.buffer = audio.createBuffer(2, audio.sampleRate * 5, audio.sampleRate);
  for (let c = 0; c < 2; c++) {
    const data = wind.buffer.getChannelData(c);
    for (let i = 0; i < data.length; i++) data[i] = Math.random() * 2 - 1;
  }
  const filter = audio.createBiquadFilter();
  filter.type = 'bandpass';
  filter.frequency.value = 340;
  filter.Q.value = 1.2;
  breathe(filter.frequency, .067, 180);
  wind.connect(filter).connect(channel(master, .21));
  wind.loop = true;
  wind.start();

  const echo = audio.createDelay();
  echo.delayTime.value = .61;
  echo.connect(channel(echo, .39));
  echo.connect(channel(master, .37, -.5));
  function note(hz, end, volume, duration, at, pan = 0, attack = .016) {
    const part = channel(master, 0, pan);
    part.connect(echo);
    const osc = voice(part, hz, at);
    osc.frequency.exponentialRampToValueAtTime(end, at + duration);
    part.gain.setValueAtTime(0, at);
    part.gain.linearRampToValueAtTime(volume, at + attack);
    part.gain.exponentialRampToValueAtTime(.0001, at + duration);
    osc.stop(at + duration + .02);
  }
  function cancel() {
    if (!rising) return;
    const now = audio.currentTime;
    rising.gain.cancelScheduledValues(now);
    rising.gain.setTargetAtTime(0, now, .06);
    rising = null;
  }
  async function update() {
    clearTimeout(pause);
    const play = enabled && !document.hidden;
    if (play) await audio.resume();
    master.gain.setTargetAtTime(play ? .58 : 0, audio.currentTime, play ? .32 : .045);
    if (!play) {
      cancel();
      pause = setTimeout(() => audio.suspend(), 250);
    }
  }
  document.addEventListener('visibilitychange', update);
  return {
    async toggle() {
      enabled = !enabled;
      await update();
      return enabled;
    },
    tick(seconds) {
      if (!enabled || document.hidden) return;
      const now = audio.currentTime;
      if (seconds <= 10) note(880, 440, .095, .25, now);
      else if (seconds % 4 === 0) {
        const hz = [440, 587.33, 329.63, 293.66, 440, 349.23, 293.66, 220][(seconds / 4) % 8];
        note(hz, hz * .999, .065, 3.8, now, Math.sin(seconds) * .6, .1);
        note(hz * 2.002, hz * 2, .018, 2.3, now, .45);
      }
    },
    charge() {
      if (!enabled) return;
      const now = audio.currentTime;
      rising = channel(master, 0);
      rising.gain.linearRampToValueAtTime(.11, now + 1.5);
      for (const hz of [55, 82.4, 110.2]) {
        const osc = voice(rising, hz);
        osc.frequency.exponentialRampToValueAtTime(hz * 4, now + 1.5);
        osc.stop(now + 1.65);
      }
    },
    cancel,
    burst() {
      cancel();
      if (!enabled || document.hidden) return;
      const now = audio.currentTime;
      note(147, 34, .55, 1.65, now);
      [146.83, 220, 293.66, 349.23, 440, 659.25, 880].forEach((hz, i) => {
        note(hz, hz, .13 - i * .016, 4, now + .075 * i, .8 * Math.sin(i * 2), .065);
      });
    },
  };
}
