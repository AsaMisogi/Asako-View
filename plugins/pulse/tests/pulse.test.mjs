// node --test plugins/pulse/tests/pulse.test.mjs
// 在同一页面中依次运行宿主 SDK 和扩展原文，仅替换 WebView2 边界、计时器和列表节点。
import assert from "node:assert/strict";
import {readFileSync} from "node:fs";
import {test} from "node:test";
import {runInNewContext} from "node:vm";

const source = path => readFileSync(new URL(path, import.meta.url), "utf8");
const sdk = source("../../../crates/asakoview-app/src/extensions/sdk.js");
const pulse = source("../pulse.js");
const settle = () => new Promise(resolve => setImmediate(resolve));

function page() {
  const port = new EventTarget(), window = new EventTarget(), document = new EventTarget();
  const nodes = new Map(), timers = new Set(), sent = [];
  const node = () => ({
    dataset: {}, children: [], setAttribute() {},
    append(el) { this.children.push(el); },
    replaceChildren(fragment) { this.children = fragment.children; },
  });
  const $ = key => {
    if (!nodes.has(key)) nodes.set(key, node());
    return nodes.get(key);
  };
  Object.assign(document, {querySelector:$, createElement:node, createDocumentFragment:node});
  window.top = window;
  window.chrome = {webview:port};
  port.postMessage = data => sent.push(structuredClone(data));
  const receive = data => port.dispatchEvent(new MessageEvent("message", {data}));
  runInNewContext(sdk + "\n" + pulse, {
    window, document, location:{origin:"https://asako.invalid"}, CustomEvent, DOMException, AbortController,
    setTimeout(fn, ms) { const t = {fn, ms}; timers.add(t); return t; },
    clearTimeout(t) { timers.delete(t); },
  });
  const visible = active => receive({type:"asako:visibility", active});
  const init = () => receive({type:"init", colors:{}});
  return {window, document, $, timers, sent, receive, visible, init};
}

test("SDK 合并宿主与页面可见性，只有就绪且可见才允许调用", async () => {
  const {window, document, visible, init, sent} = page();
  const events = [];
  window.addEventListener("asako:active", e => events.push(e.detail));
  visible(true);
  await assert.rejects(window.asako.invoke(""), /not_ready/);
  init();
  visible(true);
  document.hidden = true;
  document.dispatchEvent(new Event("visibilitychange"));
  await assert.rejects(window.asako.invoke(""), /inactive/);
  assert.deepEqual(events, [true, false]);
  assert.equal(sent.length, 0);
});

test("进度按请求分发；超时只取消一次，迟到的进度和结果不影响后续请求", async () => {
  const {window, init, visible, sent, receive, timers} = page();
  init(); visible(true);
  const progress = [];
  const request = window.asako.invoke("a", {timeoutMs:100, onProgress:p => progress.push(p.received)});
  const [{id}] = sent;
  assert.equal(sent[0].progress, true);
  receive({type:"progress", id, received:5, total:10});
  [...timers][0].fn();
  await assert.rejects(request, {name:"TimeoutError"});
  assert.deepEqual(sent[1], {type:"cancel", id});
  const next = window.asako.invoke("b");
  receive({type:"progress", id, received:10, total:10});
  receive({type:"reply", id, data:"old"});
  receive({type:"reply", id:sent[2].id, data:"new"});
  assert.equal(await next, "new");
  assert.deepEqual(progress, [5]);
  assert.equal(timers.size, 0);
  assert.equal(sent.length, 3);
});

test("Pulse 手动连接、条件刷新；收起侧栏发出取消，旧结果不覆盖新列表", async () => {
  const {$, init, visible, sent, receive, timers} = page();
  init(); visible(true);
  assert.equal(sent.length, 0);
  $("#connect").onclick();
  const old = sent[0];
  visible(false);
  assert.deepEqual(sent[1], {type:"cancel", id:old.id});
  assert.equal(timers.size, 0);
  visible(true);
  // 恢复后的首次刷新与上一次取消的 Promise 微任务交错。
  [...timers][0].fn();
  const item = {version:"v2", notes:"<b>原文</b>", date:"2026-12-25"};
  receive({type:"reply", id:sent[2].id, data:{status:200, etag:"E", items:[item]}});
  await settle();
  receive({type:"reply", id:old.id, data:{status:200, etag:"old", items:[]}});
  await settle();
  const [row] = $("main").children;
  assert.equal(row.dataset.version, "v2");
  assert.equal(row.children[1].children[0].textContent, item.notes);
  assert.equal(timers.size, 1);
  const [refresh] = timers;
  assert.ok(refresh.ms > 59000 && refresh.ms <= 60000);
  refresh.fn();
  assert.equal(sent[3].data, "E");
  receive({type:"reply", id:sent[3].id, data:{status:304}});
  await settle();
  assert.equal($("main").children[0], row);
  $("#toggle").onclick();
  assert.equal(timers.size, 0);
});
