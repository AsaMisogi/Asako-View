// 只封装当前顶层页面已有的消息通道。网络权限仍取决于清单的 handler 和脚本授权。
(() => {
  if (window !== window.top || location.origin !== "https://asako.invalid") return;
  const port = window.chrome.webview;
  const pending = new Map();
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
      initialized = true;
      sync();
    } else if (m?.type === "reply" || m?.type === "progress") {
      const call = pending.get(m.id);
      if (!call) return;
      if (m.type === "progress") call.onProgress?.({received:m.received, total:m.total});
      else call.finish(m.error == null ? null : new Error(m.error), m.data);
    }
  });

  function invoke(data, {signal, timeoutMs = 35000, onProgress} = {}) {
    return new Promise((resolve, reject) => {
      if (signal?.aborted) return reject(signal.reason);
      if (!initialized) return reject(new Error("not_ready"));
      if (!active) return reject(new Error("inactive"));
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
      pending.set(id, {finish, onProgress});
      signal?.addEventListener("abort", abort, {once:true});
      try { port.postMessage({type:"invoke", id, data, progress:typeof onProgress === "function"}); }
      catch (error) { finish(error); }
    });
  }
  window.asako = Object.freeze({invoke, get active() {return active;}});
})();
