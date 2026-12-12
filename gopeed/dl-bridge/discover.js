// Only explicitly tagged pages leave Gopeed's native resolver.
gopeed.events.onResolve(async function(ctx) {
  const match = ctx.req.url.match(/^(https?:\/\/.+?)#dl-media$/);
  if (!match) return;
  const s = gopeed.settings || {};
  const endpoint = String(s.endpoint || "http://127.0.0.1:9631").replace(/\/+$/, "");
  if (!s.token || !/^http:\/\/127\.0\.0\.1:[0-9]{1,5}$/.test(endpoint)) {
    throw new MessageError("请先配对本机 dl 服务。");
  }
  const response = await fetch(endpoint + "/v1/gopeed/resolve", {
    method: "POST", redirect: "error",
    headers: {"Content-Type": "application/json", Authorization: "Bearer " + s.token},
    body: JSON.stringify({url:match[1], discover:true}),
  });
  const result = await response.json();
  if (!response.ok) throw new MessageError(result.error.message);
  ctx.res = result.resource;
});
