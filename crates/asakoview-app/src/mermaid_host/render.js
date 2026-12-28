// 仅在已核验来源的空白页安装一次。没有 SDK、文件句柄或脚本回调接口；
// 文档只作为 render 的字符串参数，输出 SVG 在离线 XML 文档里规范化，从不挂到网页上。
(() => {
  const bridge = window.chrome.webview;
  const engine = window.mermaid;
  if (!engine) return bridge.postMessage("unavailable");
  const fixed = {
    startOnLoad: false, securityLevel: "strict", theme: "base",
    // v13 核心已只输出 SVG text；不注册 HTML 标签插件，并显式关闭旧版图种选项。
    htmlLabels: false, flowchart: {htmlLabels: false}, class: {htmlLabels: false},
    imageLabels: false, suppressErrorRendering: true,
    maxTextSize: 1024 * 1024, maxEdges: 16384,
    // v13 默认把颜色编码成 CSS var / color-mix。生成时直接展开，避免 resvg 退回黑色。
    output: {cssVariables: false},
    secure: ["secure", "securityLevel", "startOnLoad", "suppressErrorRendering",
      "maxTextSize", "maxEdges", "htmlLabels", "imageLabels", "theme", "themeVariables",
      "themeCSS", "output", "fontFamily"]
  };
  engine.initialize(fixed);

  function variables({dark, canvas, chrome, surface, elevated, line, ink, muted, accent, node}) {
    // 色阶用当前纸色和节点色调和，避免明暗切换后仍用固定白底或黑字。
    const mix = (a, b, weight) => "#" + [1, 3, 5].map(i => {
      const channel = s => parseInt(s.slice(i, i + 2), 16);
      return Math.round(channel(a) * (1 - weight) + channel(b) * weight)
        .toString(16).padStart(2, "0");
    }).join("");
    // 自定义强调色可能比纸色更亮或更暗，不能只凭窗口明暗决定分支标签的前景色。
    const labelOn = color => {
      const luminance = [1, 3, 5].reduce((sum, i, n) => {
        const s = parseInt(color.slice(i, i + 2), 16) / 255;
        const linear = s <= 0.04045 ? s / 12.92 : ((s + 0.055) / 1.055) ** 2.4;
        return sum + [0.2126, 0.7152, 0.0722][n] * linear;
      }, 0);
      return luminance > 0.179 ? "#000000" : "#ffffff";
    };
    const v = {
      darkMode: dark, useGradient: false, fontFamily: "Microsoft YaHei, sans-serif",
      background: surface, primaryColor: node, primaryTextColor: ink,
      primaryBorderColor: accent, lineColor: ink, textColor: ink, titleColor: ink,
      mainBkg: node, nodeBorder: accent, nodeTextColor: ink, clusterBkg: chrome,
      clusterBorder: mix(line, accent, 0.65), edgeLabelBackground: surface, flowchartEdgeLabelColor: ink,
      secondaryColor: mix(node, accent, 0.13), secondaryTextColor: ink, secondaryBorderColor: accent,
      tertiaryColor: canvas, tertiaryTextColor: ink, tertiaryBorderColor: accent,
      actorBkg: node, actorBorder: accent, actorTextColor: ink, actorLineColor: muted,
      signalColor: ink, signalTextColor: ink, labelBoxBkgColor: node, labelTextColor: ink,
      noteBkgColor: elevated, noteTextColor: ink, noteBorderColor: accent,
      pieStrokeColor: surface, pieOuterStrokeColor: ink, pieSectionTextColor: ink,
      taskBkgColor: node, taskBorderColor: accent, taskTextColor: ink,
      taskTextOutsideColor: ink, gitCommitLabelColor: ink, gitCommitLabelBackground: surface
    };
    // 同一条分支的线和标签底需要不同亮度；线须在纸上可见，底须能衬出正文色。
    const hues = [accent, "#159783", "#b2669a", "#d28a26", "#7172c9", "#729c32"];
    for (let i = 0; i < 12; i++) {
      const hue = hues[i % hues.length];
      const fill = mix(node, hue, i === 0 ? 0 : i < 6 ? 0.33 : 0.19);
      const stroke = mix(accent, hue, 0.55);
      v["cScale" + i] = fill;
      v["cScaleLabel" + i] = ink;
      v["cScaleInv" + i] = stroke;
      v["pie" + (i + 1)] = fill;
      v["git" + i] = stroke;
      v["gitBranchLabel" + i] = labelOn(stroke);
    }
    return v;
  }

  function normalize(result, {ink, surface, node, onPaper}) {
    const doc = new DOMParser().parseFromString(result.svg, "image/svg+xml");
    const svg = doc.documentElement;
    if (svg.localName !== "svg" || doc.querySelector("parsererror")) throw Error("SVG 格式错误");
    const box = (svg.getAttribute("viewBox") || "0 0 " + result.width + " " + result.height)
      .trim().split(/[\s,]+/).map(Number);
    if (box.length !== 4 || !box.every(Number.isFinite) || box[2] <= 0 || box[3] <= 0)
      throw Error("图表尺寸无效");
    svg.setAttribute("viewBox", box.join(" "));
    svg.setAttribute("width", box[2]);
    svg.setAttribute("height", box[3]);
    svg.removeAttribute("style");
    for (const element of svg.querySelectorAll("foreignObject")) {
      // 不悄悄吞掉有内容的标签；发生上游回归时让 Rust 拒绝并回退到源码。
      if (!element.childElementCount && !element.textContent.trim()) element.remove();
    }
    for (const element of svg.querySelectorAll("[fill],[stroke],[color]")) {
      for (const key of ["fill", "stroke", "color"]) {
        if (/^(currentcolor|var\()/i.test(element.getAttribute(key) || ""))
          element.setAttribute(key, ink);
      }
    }
    if (onPaper) {
      // 派生图种和作者的 classDef 可绕过主题变量，文字可能落在任意色块上。
      // 先画纸色细衬线再填墨，保留节点配色与连线语义；不要把衬线盖在字面上。
      // SVG 只在脱离页面的文档中处理，标签和尺寸不变，不触发浏览器再排版。
      for (const label of svg.querySelectorAll("text, tspan, textPath")) {
        label.style.setProperty("fill", ink, "important");
        // 普通节点直接用已达标的节点底色作衬线，放大后不会出现贴纸般的白边。
        label.style.setProperty("stroke", label.closest(".node") ? node : surface, "important");
        label.style.setProperty("stroke-width", "1.5px", "important");
        label.style.setProperty("stroke-linejoin", "round");
        label.style.setProperty("paint-order", "stroke fill", "important");
      }
    }
    return new XMLSerializer().serializeToString(svg);
  }

  bridge.addEventListener("message", async ({data}) => {
    try {
      engine.initialize({...fixed, themeVariables: variables(data)});
      const result = await engine.render("asako", data.source);
      const svg = normalize(result, data);
      if (svg.length > 32 * 1024 * 1024) throw Error("SVG 超过 32 MiB");
      bridge.postMessage(svg);
    } catch (e) {
      bridge.postMessage("error:" + String(e.message || e).slice(0, 600));
    } finally {
      // 每张图独立初始化，排版错误不能污染下一张图的 DOM 或配置。
      document.body.replaceChildren();
    }
  });
  bridge.postMessage("ready");
})();
