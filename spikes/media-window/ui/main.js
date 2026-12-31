// window.MEDIA = { base, names, auto } is injected by the Rust side before this runs.
const log = (line) => { document.getElementById("log").textContent += line + "\n"; };

// Resolves when `event` fires; rejects on a media error or after `ms`.
const until = (el, event, ms = 15000) => new Promise((resolve, reject) => {
  const timer = setTimeout(() => reject(new Error(`no ${event} in ${ms} ms`)), ms);
  el.addEventListener(event, () => { clearTimeout(timer); resolve(); }, { once: true });
  el.addEventListener("error", () => {
    clearTimeout(timer);
    reject(new Error(`media error ${el.error?.code} ${el.error?.message}`));
  }, { once: true });
});

// Seconds of media played in 3 s. Judged by the clock, not by events: after a seek WebKitGTK plays
// but may never fire "playing" or settle the play() promise.
async function plays(el) {
  const from = el.currentTime;
  el.play().catch((e) => log(`play: ${e}`));
  await new Promise((r) => setTimeout(r, 3000));
  el.pause();
  return +(el.currentTime - from).toFixed(2);
}

// The current frame as a small JPEG, so a seek can be checked by eye afterwards.
function frame(video) {
  const canvas = document.createElement("canvas");
  [canvas.width, canvas.height] = [320, 180];
  canvas.getContext("2d").drawImage(video, 0, 0, 320, 180);
  return canvas.toDataURL("image/jpeg");
}

async function check(name) {
  const el = document.getElementById(name.endsWith(".mp4") ? "video" : "audio");
  const result = { name, seeks: [] };
  try {
    el.volume = 0; // silent: this runs on someone's desktop
    const start = performance.now();
    const ready = until(el, "loadedmetadata");
    el.crossOrigin = "anonymous"; // lets frame() read pixels
    el.src = `${MEDIA.base}/${name}`;
    await ready;
    result.metadata_ms = Math.round(performance.now() - start);
    result.duration = el.duration;
    if (el.videoWidth) result.size = `${el.videoWidth}x${el.videoHeight}`;
    result.seekable_end = el.seekable.length ? el.seekable.end(0) : 0;
    result.played_from_start = await plays(el);
    const end = Math.min(el.duration, 3600);
    for (const target of [end / 2, end - 100, 10]) {
      const t0 = performance.now();
      const seeked = until(el, "seeked");
      el.currentTime = target;
      await seeked;
      const seek = { target, ms: Math.round(performance.now() - t0), at: +el.currentTime.toFixed(2) };
      if (el.videoWidth) seek.frame = frame(el);
      result.seeks.push(seek);
      seek.played = await plays(el);
      if (el.videoWidth) seek.frame_after = frame(el);
    }
  } catch (e) {
    result.error = String(e);
  }
  return result;
}

(async () => {
  if (!MEDIA.auto) {
    document.getElementById("video").src = `${MEDIA.base}/${MEDIA.names.find((n) => n.endsWith(".mp4"))}`;
    document.getElementById("audio").src = `${MEDIA.base}/${MEDIA.names.find((n) => n.endsWith(".flac"))}`;
    return;
  }
  const results = [];
  for (const name of MEDIA.names) results.push(await check(name));
  log(JSON.stringify(results, (k, v) => (k.startsWith("frame") ? "[jpeg]" : v), 1));
  await fetch(`${MEDIA.base}/report`, { method: "POST", body: JSON.stringify(results) });
})();
