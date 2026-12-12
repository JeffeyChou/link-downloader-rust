// Native Gopeed tasks own selection and transfers. Only local control calls
// carry the pairing token. Data requests use a separate read-only credential.
function settings() {
  const s = gopeed.settings || {};
  const endpoint = String(s.endpoint || "http://127.0.0.1:9631").replace(/\/+$/, "");
  if (!/^http:\/\/127\.0\.0\.1:[0-9]{1,5}$/.test(endpoint)) {
    throw new MessageError("请使用 dl serve 显示的 127.0.0.1 地址。");
  }
  return {
    endpoint,
    token: String(s.token || "").trim(),
    clip: String(s.clip || "").trim() || undefined,
    danmaku: s.danmaku === true,
    quality: String(s.quality || "balanced"),
    connections: Number(s.cloud_connections || 0),
    loginBrowser: s.login_mode === "browser",
    keepTracks: s.keep_tracks === true,
    allowUnknown: s.allow_unknown !== false,
    quarkAccount: String(s.quark_account || "").trim() || undefined,
    allowSave: s.allow_cloud_save === true,
  };
}

async function call(path, body) {
  const s = settings();
  if (!s.token) {
    throw new MessageError("请运行 dl gopeed setup，安装配对后的本地扩展，或在设置里填写 dl serve token。");
  }
  let response;
  try {
    response = await fetch(s.endpoint + path, {
      method: "POST",
      redirect: "error",
      headers: {"Content-Type": "application/json", Authorization: "Bearer " + s.token},
      body: JSON.stringify(body),
    });
  } catch (_) {
    throw new MessageError("无法连接本机 Rust 服务。请运行 dl gopeed setup，并检查代理是否允许访问 127.0.0.1。");
  }
  let data;
  try {
    data = await response.json();
  } catch (_) {
    throw new MessageError("本机 Rust 服务返回了无效的响应。");
  }
  if (!response.ok) {
    const detail = data.error || {};
    const err = new Error((detail.message || "Bridge failed") + " (" + (detail.code || response.status) + ")");
    err.loginSite = data.login_site;
    err.loginAccount = data.login_account || (data.login_site === "quark" ? s.quarkAccount : undefined);
    err.code = detail.code;
    throw err;
  }
  return data;
}

async function withLogin(operation) {
  try {
    return await operation();
  } catch (e) {
    if (!e.loginSite) throw e;
    let session = await call("/v1/gopeed/login", {site: e.loginSite, account: e.loginAccount, browser: settings().loginBrowser});
    const deadline = Date.now() + 35000;
    while (session.status.state === "waiting" && Date.now() < deadline) {
      await new Promise(resolve => setTimeout(resolve, 700));
      session = await call("/v1/gopeed/login", {site: e.loginSite, account: e.loginAccount, id: session.id});
    }
    if (session.status.state === "ready") return await operation();
    if (session.status.state === "failed") throw new Error(session.status.message);
    throw new Error("请在已打开的二维码或浏览器中完成登录，然后重新解析或继续该任务。");
  }
}

gopeed.events.onResolve(async function(ctx) {
  const s = settings();
  const url = ctx.req.url;
  if (/#dl-media$/.test(url)) return;
  const clip = url.match(/#dl-clip=([0-9:]+-[0-9:]+)$/);
  try {
    const result = await withLogin(() => call("/v1/gopeed/resolve", {
      url: clip ? url.slice(0, clip.index) : url,
      clip: clip ? clip[1] : s.clip,
      danmaku: s.danmaku || /#dl-ass$/.test(url),
      account: s.quarkAccount,
      prompt_password: true,
      quality: s.quality,
      keep_tracks: s.keepTracks,
      allow_unknown: s.allowUnknown,
    }));
    ctx.res = result.resource;
  } catch (e) {
    if (ctx.res && ctx.res.files && ctx.res.files.length) return;
    throw new MessageError(String(e.message || e));
  }
});

gopeed.events.onStart(async function(ctx) {
  const req = ctx.task.meta.req;
  if (req.labels && req.labels.dl_video) {
    const headers = req.extra && req.extra.header || {};
    const bearer = headers.Authorization || headers.authorization;
    if (bearer && bearer.startsWith("Bearer ")) {
      try {
        await withLogin(() => call("/v1/gopeed/prepare-video", {
          id: req.labels.dl_video, key: bearer.slice(7),
        }));
      } catch (e) {
        throw new MessageError(String(e.message || e));
      }
    }
    return;
  }
  const id = req.labels && req.labels.dl_file;
  if (!id) return;
  const s = settings();
  try {
    const result = await withLogin(() => call("/v1/gopeed/start", {
      ticket: id,
      connections: s.connections,
      account: s.quarkAccount,
      allow_save: s.allowSave,
      prompt_save: true,
    }));
    if (result.direct) {
      req.setHeaders(result.direct.headers || {});
      req.setUrl(result.direct.url);
      if (req.proxy) req.proxy.mode = "follow";
    }
  } catch (e) {
    if (e.code === "SAVE_CONSENT_REQUIRED" || e.code === "TRAFFIC_QUOTA") {
      throw new MessageError("此文件需要转存。若同意在自己网盘保留副本，请启用扩展设置中的「允许云端转存」并继续。");
    }
    throw new MessageError(String(e.message || e));
  }
});

gopeed.events.onDone(async function(ctx) {
  const meta = ctx.task.meta;
  const labels = meta.req && meta.req.labels || {};
  if (labels.dl_file) await call("/v1/gopeed/release", {ticket: labels.dl_file});
  if (labels.dl_merge) {
    const result = await call("/v1/gopeed/done", {merge: labels.dl_merge, path: meta.opts.path + "/" + meta.opts.name});
    if (result.status === "merged") gopeed.logger.info("音视频已合并。");
  } else if (labels.dl_video || labels.dl_file || labels.dl_track) {
    await call("/v1/gopeed/feedback", {failed:false});
  }
});

gopeed.events.onError(async function(ctx) {
  const labels = ctx.task.meta.req.labels || {};
  if (labels.dl_track && !labels.dl_retried && /(?:401|403|410|412|567)/.test(String(ctx.error))) {
    const req = ctx.task.meta.req;
    try {
      const updated = await call("/v1/gopeed/refresh-track", {
        id: labels.dl_track,
        retained: !ctx.task.progress || ctx.task.progress.downloaded !== 0,
      });
      if (updated.url !== req.url) {
        req.putLabel("dl_retried", "1");
        req.setHeaders(updated.headers);
        req.setUrl(updated.url);
        await ctx.task.continue();
        return;
      }
    } catch (_) {
      gopeed.logger.warn("无法安全刷新当前媒体轨道，已保留下载断点。");
    }
  }
  if (labels.dl_file || labels.dl_video || labels.dl_merge || labels.dl_track) {
    await call("/v1/gopeed/feedback", {failed:true, notify:true});
  }
  if (!labels.dl_file) return;
  const status = await call("/v1/gopeed/file-status", {ticket: labels.dl_file});
  if (status.state === "integrity_failed") {
    gopeed.logger.error("网盘文件完整性校验失败，已保留部分文件。请检查源文件。");
  }
});
