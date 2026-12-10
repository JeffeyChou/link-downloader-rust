// dl bridge for Gopeed: resolve links with the local `dl serve`, let Gopeed
// download the returned requests, and ask dl to merge separate video/audio
// tracks when both have finished. No credentials leave dl: it refuses sources
// that need cookies or authorization headers. See docs/gopeed.md.

function settings() {
  const s = gopeed.settings || {};
  return {
    endpoint: String(s.endpoint || "http://127.0.0.1:9631").replace(/\/+$/, ""),
    token: String(s.token || "").trim(),
    quality: String(s.quality || "balanced"),
    keepTracks: s.keep_tracks === true,
  };
}

async function call(path, body) {
  const s = settings();
  if (!s.token) {
    throw new MessageError("dl bridge: run `dl serve` and paste its token into this extension's settings");
  }
  let response;
  try {
    response = await fetch(s.endpoint + path, {
      method: "POST",
      headers: { "Content-Type": "application/json", Authorization: "Bearer " + s.token },
      body: JSON.stringify(body),
    });
  } catch (e) {
    throw new MessageError("dl bridge: cannot reach " + s.endpoint + "; start it with `dl serve`");
  }
  let data = {};
  try {
    data = await response.json();
  } catch (e) {
    data = {};
  }
  if (!response.ok) {
    const error = data.error || {};
    throw new MessageError("dl: " + (error.message || "HTTP " + response.status) + (error.code ? " (" + error.code + ")" : ""));
  }
  return data;
}

gopeed.events.onResolve(async function (ctx) {
  const s = settings();
  try {
    const data = await call("/v1/gopeed/resolve", {
      url: ctx.req.url,
      quality: s.quality,
      keep_tracks: s.keepTracks,
    });
    ctx.res = data.resource;
  } catch (e) {
    // Another extension that ran earlier may already have resolved this link;
    // keep its result instead of failing the whole resolve.
    if (ctx.res && ctx.res.files && ctx.res.files.length > 0) {
      gopeed.logger.warn(String(e && e.message ? e.message : e));
      return;
    }
    throw e;
  }
});

gopeed.events.onDone(async function (ctx) {
  const meta = ctx.task.meta;
  const id = meta.req && meta.req.labels && meta.req.labels.dl_merge;
  if (!id) {
    return;
  }
  await call("/v1/gopeed/done", { merge: id, path: meta.opts.path + "/" + meta.opts.name });
});
