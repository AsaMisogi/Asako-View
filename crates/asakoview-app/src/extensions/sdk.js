// 只封装当前顶层页面已有的消息通道。网络权限仍取决于清单的 handler 和脚本授权。
(() => {
  if (window !== window.top || location.origin !== "https://asako.invalid") return;
  const port = window.chrome.webview;
  const pending = new Map();
  let shared = false;
  let sequence = 0, visible = false, active = false, initialized = false;
  function sync() {
    const next = initialized && visible && !document.hidden;
    if (active === next) return;
    active = next;
    window.dispatchEvent(new CustomEvent("asako:active", {detail: active}));
  }
  document.addEventListener("visibilitychange", sync);
  port.addEventListener("message", event => {
    const m = event.data;
    if (m?.type === "asako:visibility") {
      // 内部通知不透传给无条件转发宿主消息的旧扩展。
      event.stopImmediatePropagation();
      visible = m.active;
      sync();
    } else if (m?.type === "init") {
      shared = m.capabilities?.read_bytes === true && typeof port.releaseBuffer === "function";
      initialized = true;
      sync();
    } else if (m?.type === "reply" || m?.type === "progress") {
      const call = pending.get(m.id);
      if (!call) return;
      if (m.type === "progress") call.onProgress?.({received:m.received, total:m.total});
      else if (m.error === "Timeout") call.finish(new DOMException("Timeout", "TimeoutError"));
      else call.finish(m.error == null ? null : new Error(m.error), m.data);
    }
  });

  // 只读映射不能交给会原地修改/转移 ArrayBuffer 的解析器。包括迟到的取消帧，
  // 都在这个回调内归还映射；对外只交付一次连续复制得到的普通内存。
  if (typeof port.releaseBuffer === "function") {
    port.addEventListener("sharedbufferreceived", event => {
      const meta = event.additionalData;
      if (meta?.type !== "asako:bytes") return;
      const call = pending.get(meta.id);
      let buffer;
      try {
        buffer = event.getBuffer();
        if (call?.binary) call.finish(null, buffer.slice(0));
      } catch (error) {
        call?.finish(error);
      } finally {
        if (buffer) port.releaseBuffer(buffer);
      }
    });
  }
  function request(frame, {signal, timeoutMs = 35000, onProgress} = {}) {
    return new Promise((resolve, reject) => {
      if (signal?.aborted) return reject(signal.reason);
      if (!initialized) return reject(new Error("not_ready"));
      if (frame.type === "invoke" && !active) return reject(new Error("inactive"));
      if (pending.size >= 8) return reject(new Error("busy"));
      if (!Number.isFinite(timeoutMs) || timeoutMs < 1 || timeoutMs > 2147483647)
        return reject(new RangeError("timeoutMs"));
      const id = "asako:" + (++sequence);
      // 无论成功、拒绝、超时还是主动中止，都先解除订阅。已取消的回包不会命中新调用。
      function finish(error, result) {
        if (!pending.delete(id)) return;
        clearTimeout(timer);
        signal?.removeEventListener("abort", abort);
        if (error != null) reject(error);
        else resolve(result);
      }
      function cancel(error) {
        finish(error);
        port.postMessage({type:"cancel", id});
      }
      const abort = () => cancel(signal.reason ?? new DOMException("Aborted", "AbortError"));
      const timer = setTimeout(() => cancel(new DOMException("Timeout", "TimeoutError")), timeoutMs);
      pending.set(id, {finish, onProgress, binary:frame.type === "read_bytes" || frame.type === "read_asset"});
      signal?.addEventListener("abort", abort, {once:true});
      try { port.postMessage({...frame, id, timeoutMs:Math.floor(timeoutMs), progress:typeof onProgress === "function"}); }
      catch (error) { finish(error); }
    });
  }
  function invoke(data, options) {
    return request({type:"invoke", data}, options);
  }
  async function readBytes({offset, length, signal}) {
    if (!Number.isSafeInteger(offset) || offset < 0) throw new RangeError("invalid_offset");
    if (!Number.isInteger(length) || length < 1 || length > 1048576) throw new RangeError("invalid_length");
    const data = await request({type:shared ? "read_bytes" : "read", offset, length, binary:true}, {signal});
    if (data instanceof ArrayBuffer) return data;
    if (data?.eof) return new ArrayBuffer(0);
    if (data?.offset !== offset || typeof data.base64 !== "string") throw new Error("invalid_chunk");
    if (Uint8Array.fromBase64) return Uint8Array.fromBase64(data.base64).buffer;
    const raw = atob(data.base64);
    const bytes = new Uint8Array(raw.length);
    for (let i = 0; i < raw.length; i++) bytes[i] = raw.charCodeAt(i);
    return bytes.buffer;
  }
  // 私有资源只能使用只读 SharedBuffer；不降级到普通文件或 Base64。
  async function readAsset(assetId, {offset = 0, length = 1048576, signal} = {}) {
    if (!shared) throw new Error("unsupported");
    if (typeof assetId !== "string" || !assetId) throw new TypeError("invalid_asset");
    if (!Number.isSafeInteger(offset) || offset < 0) throw new RangeError("invalid_offset");
    if (!Number.isInteger(length) || length < 1 || length > 1048576) throw new RangeError("invalid_length");
    const data = await request({type:"read_asset", assetId, offset, length}, {signal});
    if (data?.eof) return new ArrayBuffer(0);
    if (!(data instanceof ArrayBuffer)) throw new Error("invalid_chunk");
    return data;
  }
  // 单向更新本页，不占用 invoke 配额。空对象或 null 恢复全部，字段为 null 只恢复该字段。
  function setTabStyle(style) {
    port.postMessage({type:"tab_style", style});
  }
  window.asako = Object.freeze({invoke, readBytes, readAsset, setTabStyle, get active() {return active;}});
})();
