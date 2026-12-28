// The recorder. Sound that Dobby hasn't confirmed is only in this page's memory, never in the browser's
// storage.
"use strict";

const RATE = 16000;
const PIECE = 5 * RATE;
/** Half an hour of sound that waits for the connection: about 60 MB. */
const MOST_WAITING = 360;
/** Dobby gives up on a start after 80 seconds. */
const START_WAIT_MS = 95000;
const DROPPED = "The meeting was deleted in the dashboard, or its notes don't wait for a recording any more. Dobby deleted everything that it heard.";
/** More than this between two batches, and something was missed. */
const MISSED_MS = 2000;
const TOO_QUIET = 0.002;
const TOO_LOUD = 0.98;
/**
 * How far speech has to stand above the room, in dB. Estimates: with a crowd mixed into recorded speech, half
 * of the words were wrong at 5 dB. No real room has been tried yet.
 */
const CLEAR_DB = 15;
const USABLE_DB = 5;
const ROOM_SECONDS = 3;
const SENTENCE_SECONDS = 5;
/** In levels: the microphone tells ten a second. */
const MINUTE = 600;
const DISTORTED = "The sound is distorted. Move the microphone a little away.";
const HEARS_NOTHING = "Dobby hears almost nothing. Is this the right microphone, and is it close enough?";

const id = (name) => document.getElementById(name);
const page = id("recorder").dataset;
const wait = (ms) => new Promise((done) => setTimeout(done, ms));

let context, stream, source, node, screenLock;
/** "before", "recording", "paused", "stopping" or "over". */
let state = "before";
let key = "";
/**
 * When the recording began, by this page's own clock: nobody can set that one. Dobby's answers keep it right, for
 * example when it stood still while the computer slept.
 */
let began = 0;
let longest = 0;
const now = () => performance.now();
/** Dobby waits this long for a browser that doesn't answer, then it ends the recording. */
let longestAway = 0;

/** The piece that is being filled. */
let parts = [];
let filled = 0;
let startsAt = 0;
/** Where the last sound ended, and why there is none after it. */
let soundEnd = null;
let gap = "away";

/** Pieces that Dobby hasn't confirmed, in order. */
let waiting = [];
let nextNumber = 0;
let sending = false;
/** When this page last asked something that Dobby answered, by both clocks of this computer. */
let lastAnswer = { page: 0, wall: 0 };
let trouble = false;
/** Dobby gets the sound, but can't turn it into text. */
let notHeard = false;
/** Much sound waits at Dobby, and becomes text. */
let catchingUp = false;
/** Since Dobby last had everything as text. */
let hasLost = false;
let wake = () => {};

function say(element, text) {
  // Told again, a screen reader would repeat it.
  if (element.textContent !== text) element.textContent = text;
  element.hidden = !text;
}

function show(name) {
  for (const part of ["before", "during", "after"]) id(part).hidden = part !== name;
}

// ---------- Microphone ----------

async function listen() {
  const chosen = id("microphone").value;
  // Speech to text understands less after noise was removed. Not every browser lets it be turned off.
  const audio = { echoCancellation: false, noiseSuppression: false, autoGainControl: false };
  if (chosen) audio.deviceId = { exact: chosen };
  const heard = await navigator.mediaDevices.getUserMedia({ audio });
  stream?.getTracks().forEach((track) => track.stop());
  stream = heard;
  const [track] = stream.getAudioTracks();
  track.addEventListener("ended", () => hearAgain());
  if (!context) {
    context = new AudioContext();
    await context.audioWorklet.addModule("/recorder-microphone.js");
    context.addEventListener("statechange", () => hearAgain());
    node = new AudioWorkletNode(context, "microphone", {
      channelCount: 1,
      channelCountMode: "explicit",
      outputChannelCount: [1],
    });
    // The page can be late. How late, the clock of the sound says.
    node.port.onmessage = ({ data }) => hear(data, now() - Math.max(0, context.currentTime - data.until) * 1000);
    // It gives only silence, but without an output some browsers don't run it.
    node.connect(context.destination);
  }
  source?.disconnect();
  source = context.createMediaStreamSource(stream);
  source.connect(node);
  await context.resume();
  quiet.since = now();
  await listMicrophones(track);
}

async function listMicrophones(track) {
  const devices = await navigator.mediaDevices.enumerateDevices();
  const now = track.getSettings().deviceId;
  const options = devices.filter((device) => device.kind === "audioinput").map((device, at) => {
    const name = device.label || `Microphone ${at + 1}`;
    return new Option(name, device.deviceId, false, device.deviceId === now);
  });
  id("microphone").replaceChildren(...options);
  id("choice").hidden = options.length < 2;
}

function microphoneProblem(error) {
  if (error.name === "NotAllowedError") {
    return "The browser may not use the microphone. Allow it in the browser's settings for this page, then try again.";
  }
  if (error.name === "NotFoundError" || error.name === "OverconstrainedError") {
    return "There is no such microphone. Connect one, then try again.";
  }
  return "The microphone doesn't work. Another app may be using it. Close that app, then try again.";
}

async function testMicrophone() {
  try {
    await listen();
    say(id("microphone-problem"), "");
    id("level-test").hidden = false;
    say(id("test"), "Test again");
    measure();
  } catch (error) {
    say(id("microphone-problem"), microphoneProblem(error));
    id("level-test").hidden = true;
  }
  mayStart();
}

/** After a call, a locked screen or an unplugged microphone. */
let trying = false;
async function hearAgain() {
  const isDeaf = () => context.state !== "running" || stream.getAudioTracks()[0].readyState === "ended";
  if (trying || !["recording", "paused"].includes(state) || !isDeaf()) return;
  trying = true;
  try {
    if (stream.getAudioTracks()[0].readyState === "ended") await listen();
    // Without a tap, a phone may never answer.
    await Promise.race([context.resume(), wait(1500)]);
  } catch {
    // The button is there.
  }
  trying = false;
  id("deaf").hidden = !isDeaf();
}

// ---------- Sound ----------

const quiet = { since: 0, loud: [] };

function hear({ samples, level, peak }, until) {
  // An ended microphone gives silence.
  const [track] = stream.getAudioTracks();
  if (track.muted || track.readyState === "ended") return;
  const meter = state === "before" ? id("test-level") : id("level");
  // As ears do: half as loud is not half of the line.
  meter.value = Math.max(0, Math.min(1, 1 + Math.log10(Math.max(level, 1e-6)) / 2.5));
  if (state === "before") hearTest(level, peak);
  if (state !== "recording") return;
  if (until - began >= longest) return stop();
  warn(level, peak, until);
  keep(samples, until - began);
}

function warn(level, peak, until) {
  if (level > TOO_QUIET) quiet.since = until;
  quiet.loud.push(peak >= TOO_LOUD);
  if (quiet.loud.length > 50) quiet.loud.shift();
  minute.levels.push(level);
  if (minute.levels.length > MINUTE) minute.levels.shift();
  if (minute.levels.length === MINUTE && ++minute.since >= 100) {
    minute.since = 0;
    minute.isBad = isTooLoudNow(minute.levels);
  }
  let text = "";
  if (isDistorted()) text = DISTORTED;
  else if (until - quiet.since > 20000) text = HEARS_NOTHING;
  else if (minute.isBad) text = "The room has become too loud for good notes. Move the phone closer to whoever speaks.";
  say(id("level-says"), text);
}

const isDistorted = () => quiet.loud.filter(Boolean).length > 10;

/** The levels of the last minute, looked at every ten seconds. */
const minute = { levels: [], since: 0, isBad: false };

function forgetMinute() {
  Object.assign(minute, { levels: [], since: 0, isBad: false });
}

// ---------- How loud the room is ----------

const mean = (levels) => levels.reduce((sum, level) => sum + level * level, 0) / levels.length;

/** Speech has pauses, so only its louder half counts. */
function louderHalf(levels) {
  return mean(levels.toSorted((one, other) => other - one).slice(0, levels.length / 2));
}

/** Somebody speaks too early or shuts a door, so only the quieter half of the room counts. */
function quieterHalf(levels) {
  return mean(levels.toSorted((one, other) => one - other).slice(0, levels.length / 2));
}

/** How far speech stands above the room, in dB, from the power of both together and of the room alone. */
const above = (both, room) => 10 * Math.log10(Math.max(both - room, 1e-12) / Math.max(room, 1e-10));

/** What the test measures now, and the power of the sentence in the last one. */
let test = null;
let sentence = null;
/** "clear", "loud", "unusable" or, without a test, null. */
let verdict = null;

function measure() {
  test = { room: [], sentence: [] };
  verdict = null;
  isWarned = false;
  id("start").textContent = id("start").dataset.says;
  say(id("start-problem"), "");
  say(id("test-says"), `Don't speak for ${ROOM_SECONDS} seconds. Dobby listens to the room.`);
  mayStart();
}

function hearTest(level, peak) {
  if (!test) return;
  if (test.room.length < ROOM_SECONDS * 10) {
    test.room.push(level);
    if (test.room.length === ROOM_SECONDS * 10) {
      quiet.loud = [];
      say(id("test-says"), "Now say one sentence, from where people will sit.");
    }
    return;
  }
  quiet.loud.push(peak >= TOO_LOUD);
  test.sentence.push(level);
  if (test.sentence.length < SENTENCE_SECONDS * 10) return;
  const room = quieterHalf(test.room);
  const both = louderHalf(test.sentence);
  sentence = Math.max(both - room, 0);
  const db = above(both, room);
  test = null;
  if (Math.sqrt(both) < TOO_QUIET) {
    verdict = "clear";
    say(id("test-says"), HEARS_NOTHING);
  } else if (db < USABLE_DB) {
    verdict = "unusable";
    say(id("test-says"), "Too loud for good notes. Find a quieter place, or move the phone closer. Then test again.");
  } else if (isDistorted()) {
    verdict = "loud";
    say(id("test-says"), DISTORTED);
  } else if (db < CLEAR_DB) {
    verdict = "loud";
    say(id("test-says"), "It's loud here. Move the phone closer to whoever speaks.");
  } else {
    verdict = "clear";
    say(id("test-says"), "Dobby hears you clearly.");
  }
  mayStart();
}

/**
 * Whether speech has hardly stood out for a minute. When nobody speaks, it doesn't either: so the room must
 * also have become too loud for the sentence of the test.
 */
function isTooLoudNow(levels) {
  if (sentence === null) return false;
  const quietest = levels.toSorted((one, other) => one - other).slice(0, levels.length / 5);
  const room = mean(quietest);
  return above(louderHalf(levels), room) < USABLE_DB && above(sentence + room, room) < USABLE_DB;
}

function keep(samples, end) {
  const length = (samples.length * 1000) / RATE;
  if (soundEnd !== null && end - length - soundEnd > MISSED_MS) {
    finishPiece();
    soundEnd = null;
  }
  // Between two gaps the samples are the clock.
  if (soundEnd === null) startsAt = Math.max(0, end - length);
  else if (filled === 0) startsAt = soundEnd;
  soundEnd = (soundEnd ?? startsAt) + length;
  parts.push(samples);
  filled += samples.length;
  if (filled >= PIECE) finishPiece();
}

function finishPiece() {
  if (filled === 0) return;
  if (waiting.length >= MOST_WAITING) {
    // What comes next says that something is missing before it.
    parts = [];
    filled = 0;
    gap = "lost";
    lostSound = true;
    return showWaiting();
  }
  const sound = new Int16Array(filled);
  let at = 0;
  for (const part of parts) {
    sound.set(part, at);
    at += part.length;
  }
  waiting.push({ number: nextNumber++, at: Math.round(startsAt), gap, sound });
  parts = [];
  filled = 0;
  gap = "away";
  send();
}
let lostSound = false;

// ---------- Sending ----------

async function ask(method, path, body, longestWait = 40000) {
  const sent = { page: now(), wall: Date.now() };
  const answer = await fetch(path, {
    method,
    body,
    headers: { "X-Dobby-Key": key },
    signal: AbortSignal.timeout(longestWait),
  });
  const said = await answer.json().catch(() => ({}));
  if (answer.ok && Number.isInteger(said.next)) lastAnswer = sent;
  // Dobby looked at its clock somewhere between the two.
  if (said.elapsedMs !== undefined) began = Math.min(Math.max(began, sent.page - said.elapsedMs), now() - said.elapsedMs);
  return { status: answer.status, ...said };
}

/** Only Dobby itself says why. Something in between, such as Cloudflare, can refuse a request too, for a while. */
const isRefused = (answer) => (answer.status === 410 || answer.status === 403) && Boolean(answer.says);

/** Dobby takes only this number next. What it lacks before that is gone. */
function countFrom(next) {
  const [first] = waiting;
  if (next === first.number) return;
  first.gap = "lost";
  hasLost = true;
  waiting.forEach((piece, index) => {
    piece.number = next + index;
  });
  nextNumber = next + waiting.length;
}

/** What Dobby says about its speech to text. One failure alone alarms nobody. */
function learn(answer, isSure) {
  notHeard = Boolean(answer.notHeard) && (notHeard || isSure);
  catchingUp = Boolean(answer.catchingUp);
  hasLost = Boolean(answer.notHeard) || (hasLost && catchingUp);
}

async function send() {
  if (sending) return;
  sending = true;
  let tries = 0;
  while (waiting.length > 0 && state !== "over") {
    const [first] = waiting;
    let answer;
    let isSilent = false;
    try {
      const { number, at, gap: why, sound } = first;
      // Dobby may have to start its speech to text again first.
      answer = await ask("PUT", `/recorder/pieces/${number}?at=${at}&gap=${why}`, sound, START_WAIT_MS);
    } catch (error) {
      isSilent = error.name !== "TypeError";
      answer = { status: 0 };
    }
    // "End without the rest" was pressed meanwhile.
    if (state === "over") break;
    if (answer.ended || isRefused(answer)) {
      over(answer);
      break;
    }
    // Without a number the answer was cut off: whether Dobby has the piece, it says the next time.
    const isAnswer = answer.status === 200 && Number.isInteger(answer.next);
    const isTaken = isAnswer && answer.next === first.number + 1;
    if (isAnswer) learn(answer, isTaken || tries > 0);
    if (isTaken) {
      waiting.shift();
      tries = 0;
      trouble = false;
    } else {
      tries++;
      trouble = !isAnswer && (isSilent || tries > 1);
      if (isAnswer) countFrom(answer.next);
      // A piece from the future is one from a wrong clock.
      if (answer.elapsedMs !== undefined) first.at = Math.min(first.at, Math.round(answer.elapsedMs));
      if (answer.status === 400 && answer.says && tries >= 3) {
        // Dobby will never take it. The rest moves up.
        waiting.shift();
        for (const piece of waiting) piece.number--;
        nextNumber--;
        if (waiting.length > 0) waiting[0].gap = "lost";
        else gap = "lost";
        lostSound = true;
        tries = 0;
      }
      showWaiting();
      await Promise.race([wait(Math.min(15000, 1000 * 2 ** tries)), new Promise((done) => (wake = done))]);
    }
    showWaiting();
  }
  sending = false;
}

/**
 * How long Dobby still waits for this page, in milliseconds. While a computer sleeps, the page's clock can stand
 * still; the other one can be set. The one that went further counts.
 */
function stillWaits() {
  const away = Math.max(now() - lastAnswer.page, Date.now() - lastAnswer.wall);
  return Math.min(longestAway - away, began + longest + longestAway - now());
}

function inWords(pieces) {
  const seconds = pieces * 5;
  return seconds < 120 ? `${seconds} seconds` : `${Math.floor(seconds / 60)} minutes`;
}

/** What people have to know about sound that isn't text yet. */
function aboutWaiting() {
  if (!trouble) {
    return notHeard ? "Dobby can't turn the sound into text now, and some of it may be lost. Take notes by hand until this message is gone." : "";
  }
  const left = stillWaits();
  const time = new Date(Date.now() + left).toLocaleTimeString([], { hour: "numeric", minute: "2-digit" });
  if (left <= 0) {
    const byHand = state === "stopping" ? "" : " Take notes by hand from now on.";
    return `No connection to Dobby. It waited until ${time} and then ended this recording. The ${inWords(waiting.length)} of sound that waited here are lost.${byHand}`;
  }
  if (lostSound && waiting.length >= MOST_WAITING) {
    return `No connection to Dobby for half an hour. New sound is lost until it is back. The sound before that waits here, and Dobby waits for it until ${time}.`;
  }
  return `No connection to Dobby. The last ${inWords(waiting.length)} wait on this device. Keep this tab open: they are sent when the connection is back. Dobby waits for them until ${time}.`;
}

function showWaiting() {
  const text = aboutWaiting();
  say(id("connection"), text);
  say(id("catching-up"), text || !catchingUp ? "" : `Dobby is catching up.${hasLost || lostSound ? "" : " Nothing is lost."}`);
  if (state === "stopping") {
    const rest = waiting.length > 0 ? `Sending the last ${inWords(waiting.length)} of sound.` : "Everything has arrived.";
    say(id("sending"), text || rest);
    id("give-up").hidden = !text;
  }
}

// ---------- Course ----------

function mayStart() {
  // An open recording goes on without delay.
  const isTested = stream && !id("level-test").hidden && (verdict || page.goesOn);
  id("start").disabled = !(id("agreed").checked && isTested);
}

let isWarned = false;

async function start() {
  if (verdict === "unusable" && !isWarned) {
    isWarned = true;
    say(id("start-problem"), "It is too loud here: Dobby would get about half of the words wrong. Press again to start all the same.");
    id("start").textContent = "Start anyway";
    return;
  }
  test = null;
  id("start").disabled = true;
  say(id("start-problem"), "Dobby is getting ready. This can take more than a minute.");
  let answer;
  try {
    const form = new URLSearchParams({ key: page.key, meeting: page.meeting, agreed: "yes" });
    answer = await ask("POST", "/recorder/start", form, START_WAIT_MS);
  } catch (error) {
    // Dobby can still be getting ready, also after an earlier start that failed. A lost connection is a TypeError.
    const says = error.name === "TypeError" ? undefined : "Dobby needs longer than usual to get ready. Press the button again.";
    answer = { status: 0, says };
  }
  if (answer.status !== 200 || !Number.isInteger(answer.next)) {
    say(id("start-problem"), answer.says || "Dobby doesn't answer. Check the connection, then try again.");
    return mayStart();
  }
  say(id("start-problem"), "");
  key = answer.key;
  nextNumber = answer.next;
  began = now() - answer.elapsedMs;
  longest = answer.longestMs;
  longestAway = answer.awayMs;
  quiet.since = now();
  state = "recording";
  show("during");
  id("during-title").focus();
  keepScreenOn();
  tick();
  setInterval(tick, 1000);
}

async function keepScreenOn() {
  if (document.visibilityState !== "visible" || !["recording", "paused"].includes(state)) return;
  try {
    screenLock = await navigator.wakeLock.request("screen");
    say(id("screen"), "");
  } catch {
    say(id("screen"), "This browser can't keep the screen on. Turn off the automatic lock in the device's settings.");
  }
}

function clock(ms) {
  const seconds = Math.max(0, Math.floor(ms / 1000));
  const two = (value) => String(value).padStart(2, "0");
  return `${Math.floor(seconds / 3600)}:${two(Math.floor(seconds / 60) % 60)}:${two(seconds % 60)}`;
}

function tick() {
  if (!["recording", "paused"].includes(state)) return;
  const passed = now() - began;
  id("time").textContent = clock(passed);
  const left = longest - passed;
  const minutes = Math.ceil(left / 60000);
  say(id("time-left"), minutes <= 10 ? `Three hours are the longest. The recording ends in ${minutes === 1 ? "a minute" : `${minutes} minutes`}.` : "");
  if (left <= 0) return stop();
  hearAgain();
  if (now() - Math.max(lastAnswer.page, asked) > 45000) stillThere();
}

/** During a pause Dobby would think that nobody is there. */
let asked = 0;
async function stillThere() {
  asked = now();
  if (sending) return;
  try {
    const answer = await ask("POST", "/recorder/still-there");
    if (answer.ended || isRefused(answer)) return over(answer);
    if (answer.status === 200 && Number.isInteger(answer.next)) learn(answer, true);
    showWaiting();
  } catch {
    // The next one may arrive.
  }
}

function pause() {
  if (state === "recording") {
    finishPiece();
    state = "paused";
    soundEnd = null;
    // What didn't fit before the pause is no pause.
    if (gap !== "lost") gap = "paused";
  } else {
    state = "recording";
    quiet.since = now();
    forgetMinute();
  }
  const isPaused = state === "paused";
  id("during-title").textContent = isPaused ? "Paused" : "Recording";
  id("during").classList.toggle("paused", isPaused);
  id("pause").textContent = isPaused ? "Go on" : "Pause";
  say(id("say-it"), isPaused ? "Nothing is recorded until you press Go on. The pause is marked in the notes." : id("say-it").dataset.says);
}

function letGo() {
  stream?.getTracks().forEach((track) => track.stop());
  context?.close();
  screenLock?.release().catch(() => {});
}

/** Where the recording ended, and why nothing was heard right before that. */
let ending = "";

async function stop() {
  if (!["recording", "paused"].includes(state)) return;
  finishPiece();
  ending = `at=${Math.round(Math.min(now() - began, longest))}&gap=${gap}`;
  state = "stopping";
  letGo();
  show("after");
  id("after-title").focus();
  showWaiting();
  while (state === "stopping" && (sending || waiting.length > 0)) {
    send();
    await wait(300);
  }
  if (state === "stopping") await end(true);
}

async function end(hasAll) {
  for (let tries = 0; ; tries++) {
    try {
      const answer = await ask("POST", `/recorder/stop?${ending}${hasAll ? `&pieces=${nextNumber}` : ""}`);
      if (answer.ended || isRefused(answer)) break;
      // Dobby lacks some, and nothing waits here any more.
      if (Number.isInteger(answer.next)) hasAll = false;
    } catch {
      // Again. Without it, Dobby ends the recording by itself after a while.
    }
    say(id("sending"), "No connection to Dobby. Trying again.");
    await wait(Math.min(15000, 1000 * 2 ** tries));
  }
  await follow();
}

/** Dobby takes no more sound. */
function over(answer) {
  if (state === "over") return;
  const wasStopping = state === "stopping";
  const lost = waiting.length > 0 ? ` The last ${inWords(waiting.length)} of sound had not arrived and are lost.` : "";
  state = "over";
  waiting = [];
  letGo();
  show("after");
  if (answer.ended && !answer.dropped) {
    if (!wasStopping || lost) say(id("why"), `Dobby ended this recording. What had arrived is kept.${lost} The reason may be that this tab had no connection for more than half an hour, or that you may not record any more.`);
    return follow();
  }
  id("after-title").textContent = "This tab doesn't record any more";
  say(id("sending"), answer.dropped ? DROPPED : (answer.says || "Dobby doesn't take this recording any more.") + lost);
  id("after-title").focus();
}

async function follow() {
  state = "over";
  waiting = [];
  id("give-up").hidden = true;
  say(id("sending"), "Dobby is turning the last of the sound into text.");
  for (;;) {
    let answer = { status: 0 };
    try {
      answer = await ask("POST", "/recorder/progress");
    } catch {
      // Again.
    }
    if (isRefused(answer)) {
      return say(id("sending"), answer.says);
    }
    if (answer.gaps) showGaps(answer.gaps);
    if (answer.state === "heard" || answer.state === "noted") {
      say(id("sending"), "The sound is text now and is deleted. Dobby writes the notes. Your draft will be in the dashboard in a few minutes, and only you see it. You can close this tab.");
      id("to-draft").hidden = false;
      return;
    }
    if (answer.state === "failed" || answer.state === "given_up") {
      const what = answer.state === "failed" ? "turn the sound into text, and it is gone" : "write the notes";
      say(id("sending"), `Dobby couldn't ${what}. Nothing of this meeting is kept. You can write the notes by hand in the dashboard.`);
      id("to-draft").hidden = false;
      return;
    }
    await wait(3000);
  }
}

function showGaps(gaps) {
  const why = {
    paused: "paused",
    away: "nothing was heard: the tab was closed, the screen was locked or another app was open",
    lost: "sound was lost, and some words can be missing",
  };
  const lines = gaps.map((gap) => {
    const line = document.createElement("li");
    const to = gap.toMs - gap.fromMs >= 1000 ? ` to ${clock(gap.toMs)}` : "";
    line.textContent = `${clock(gap.fromMs)}${to}: ${why[gap.why]}`;
    return line;
  });
  id("gaps").replaceChildren(...lines);
  id("missing").hidden = lines.length === 0;
}

// ---------- The page ----------

if (navigator.mediaDevices?.getUserMedia && window.AudioWorkletNode) {
  id("test").disabled = false;
  id("test").addEventListener("click", testMicrophone);
  id("microphone").addEventListener("change", testMicrophone);
  id("agreed").addEventListener("change", mayStart);
  id("start").addEventListener("click", start);
  id("pause").addEventListener("click", pause);
  id("stop").addEventListener("click", stop);
  id("hear-again").addEventListener("click", hearAgain);
  id("give-up").addEventListener("click", () => {
    state = "over";
    waiting = [];
    wake();
    end(false);
  });
  addEventListener("online", () => wake());
  document.addEventListener("visibilitychange", () => {
    if (document.visibilityState !== "visible") return;
    keepScreenOn();
    hearAgain();
  });
  addEventListener("beforeunload", (event) => {
    if (["recording", "paused", "stopping"].includes(state)) event.preventDefault();
  });
  // A browser keeps ticks when a page is loaded again. Everyone has to be asked again.
  id("agreed").checked = false;
  mayStart();
} else {
  say(id("microphone-problem"), "This browser can't record. Open this page in a current Chrome, Edge, Firefox or Safari.");
}
