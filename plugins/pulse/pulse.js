"use strict";

const $ = selector => document.querySelector(selector);
const intro = $("#intro"), connect = $("#connect"), list = $("main");
const refresh = $("#refresh"), toggle = $("#toggle"), statusLine = $("#status");
const warning = $("#alert"), retry = $("#alert button");

let connected = false, paused = false, timer, pending;
let checked, etag = "", nextCheck = 0, issue = "";
const visible = () => window.asako?.active && !document.hidden;
const running = () => connected && !paused && visible();

// 只绘制文本。即使远端正文里嵌了标签、链接或图片，也不会执行或加载它们。
function append(parent, tag, text) {
  const el = document.createElement(tag);
  el.textContent = text;
  parent.append(el);
  return el;
}

function showReleases(items) {
  const open = new Map(Array.from(list.children, el => [el.dataset.version, el.open]));
  const content = document.createDocumentFragment();
  items.forEach(({version, date, preview, notes}, index) => {
    const row = append(content, "details", "");
    row.dataset.version = version;
    row.open = open.get(version) ?? index === 0;
    const summary = append(row, "summary", "");
    append(summary, "b", version);
    if (preview || index === 0) append(summary, "span", preview ? "预发布" : "最新");
    append(summary, "time", new Date(date).toLocaleDateString("zh-CN")).dateTime = date;
    const body = append(row, "div", "");
    body.className = "notes";
    for (let line of (notes || "暂无发布说明").split(/\r?\n/)) {
      line = line.trim();
      if (!line || /^#\s+AsakoView /i.test(line)) continue;
      const heading = /^#+\s+/.test(line), bullet = /^[-*] /.test(line);
      line = line.replace(/^#+\s+/, "").replace(/^[-*] /, "• ").replace(/\*\*|\x60/g, "");
      append(body, "div", line).className = heading ? "heading" : bullet ? "bullet" : "";
    }
  });
  if (!items.length) append(content, "p", "还没有公开发布的版本。");
  list.replaceChildren(content);
}

// 自动检查只更新状态栏，保留原列表、滚动位置和已展开的段落。
function controls() {
  intro.hidden = connected;
  refresh.hidden = toggle.hidden = list.hidden = !connected;
  refresh.disabled = retry.disabled = !!pending;
  refresh.title = refresh.ariaLabel = "立即刷新";
  toggle.title = toggle.ariaLabel = paused ? "继续自动刷新" : "暂停自动刷新";
  $("#toggle path").setAttribute("d", paused ? "M7 4l12 8-12 8Z" : "M8 5v14M16 5v14");
  warning.hidden = !issue;
  $("#alert span").textContent = issue;
  const last = checked ? checked.toLocaleTimeString("zh-CN", {hour12: false}) : "";
  statusLine.textContent = pending ? "正在刷新…" : paused ? "已暂停自动刷新"
    : !checked ? "GitHub Releases" : (issue ? "上次成功 " : "已检查 ") + last;
}

function schedule() {
  clearTimeout(timer);
  if (running()) timer = setTimeout(load, Math.max(0, nextCheck - Date.now()));
}

async function load() {
  if (!connected || !visible() || pending) return;
  clearTimeout(timer);
  const request = pending = new AbortController();
  controls();
  try {
    const data = await window.asako.invoke(etag, {signal: request.signal, timeoutMs: 15000});
    if (pending !== request) return;
    if (data.status === 200) {
      if (!checked || !data.etag || data.etag !== etag) showReleases(data.items);
      etag = data.etag || "";
    } else if (data.status !== 304 || !checked) {
      if ([403, 429].includes(data.status)) {
        paused = true;
        issue = "GitHub 暂时限制了访问，请稍后再试。";
      } else {
        issue = "GitHub 请求失败（" + data.status + "）。";
      }
      return;
    }
    checked = new Date();
    issue = "";
  } catch (error) {
    if (pending !== request) return;
    issue = error.name === "TimeoutError" ? "连接超时。" : "未能更新，请检查网络连接。";
  } finally {
    // 离开页面后旧任务即使晚到，也不能改新任务的状态或额外开启一个定时器。
    if (pending === request) {
      pending = null;
      nextCheck = Date.now() + 60000;
      controls();
      schedule();
    }
  }
}

function stopRefresh() {
  clearTimeout(timer);
  pending?.abort();
  pending = null;
  controls();
}

connect.onclick = () => {
  if (!window.asako?.invoke) {
    $("p").textContent = "请使用 AsakoView 1.3.2 或更高版本打开。";
    connect.disabled = true;
    return;
  }
  connected = true;
  controls();
  load();
};
refresh.onclick = retry.onclick = load;
toggle.onclick = () => {
  paused = !paused;
  if (paused) stopRefresh();
  else load();
};

// 关闭侧栏或切换页面时断开在途调用；短暂离开再回来，不会提前发出下一次请求。
function onVisibility() {
  if (!visible()) stopRefresh();
  else if (!pending) schedule();
}
window.addEventListener("asako:active", onVisibility);
document.addEventListener("visibilitychange", onVisibility);
window.addEventListener("pagehide", stopRefresh);
window.chrome.webview.addEventListener("message", ({data}) => {
  if (data.type !== "init" && data.type !== "context") return;
  for (const [name, color] of Object.entries(data.colors)) {
    document.documentElement.style.setProperty("--" + name, color);
  }
});
