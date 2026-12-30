// 运行在通过主导航校验的本地阅读页。只接受宿主生成的 RGB，不接触文件名或 CSS 变量。
(colors, revision) => {
    const key = Symbol.for("asakoview.document.paper.v1");
    const previous = window[key];
    if (previous && previous.revision > revision) return true;
    previous?.dispose();
    if (!colors) return true;

    const [paper, ink, selected, link, code] = colors;
    const style = document.createElementNS("http://www.w3.org/1999/xhtml", "style");
    style.media = "screen";
    // 只使用结构选择器，避免改作者的 class、内联样式、表单属性或数据集。
    function selector(node) {
        const parts = [];
        while (node && node !== document.documentElement) {
            if (parts.length > 40) return null;
            parts.push(":nth-child(" + (Array.prototype.indexOf.call(node.parentElement.children,node)+1) + ")");
            node = node.parentElement;
        }
        return ":root" + parts.reverse().map(p => ">" + p).join("");
    }
    function neutral(color) {
        const rgb = /^rgb\((\d+), (\d+), (\d+)\)$/.exec(color);
        if (!rgb) return false;
        const v = rgb.slice(1).map(Number);
        return Math.max(...v) - Math.min(...v) <= 24;
    }
    function refresh() {
        if (window[key]?.style !== style) return;
        // 先恢复作者层再批量采样，最后一次性提交。图文混排的彩色区域保留原配套前景。
        style.disabled = true;
        const skip = new WeakSet();
        const rules = [];
        const nodes = document.querySelectorAll("html, body, body *");
        for (let i=0; i<Math.min(nodes.length,6000); i++) {
            const el=nodes[i];
            if (skip.has(el.parentElement)) {skip.add(el);continue;}
            if (el.matches("style,script,template,meta,link,br,hr,img")) continue;
            const s=getComputedStyle(el), bg=s.backgroundColor, fg=s.color;
            const clear=bg==="rgba(0, 0, 0, 0)";
            const excluded=el.matches("input,button,textarea,select,form,svg,canvas,video,audio,iframe,picture,object,embed,[contenteditable],[role=img]")
                || s.backgroundImage!=="none" || (!clear && !neutral(bg));
            const path=selector(el);
            if (!path) continue;
            if (excluded) {
                skip.add(el);
                if (/^rgba?\([\d., ]+\)$/.test(fg)) rules.push(path+"{color:"+fg+"!important}");
                continue;
            }
            const isLink=el.matches("a:any-link");
            const isCode=el.matches("pre,code,kbd,samp");
            const back=isCode?code:(!clear||el.matches("html,body"))?paper:null;
            const front=isLink?link:neutral(fg)?ink:null;
            if (front||back) rules.push(path+"{"+(front?"color:"+front+"!important;":"")+
                (back?"background-color:"+back+"!important;":"")+"}");
        }
        rules.push("::selection{background-color:"+selected+"!important;color:"+ink+"!important}");
        style.textContent="@media screen{"+rules.join("\n")+"}";
        style.disabled=false;
    }
    // 热换 link 的回调会先移除旧表，再在微任务中按最新预设采样。
    const loaded=e=>{if(e.target?.matches?.('link[rel~="stylesheet" i]')) queueMicrotask(refresh)};
    function dispose(){
        document.removeEventListener("load",loaded,true);
        document.removeEventListener("error",loaded,true);
        style.remove();
        if (window[key]?.style===style) delete window[key];
    }
    try {
        window[key]={style,revision,dispose};
        (document.head||document.documentElement).append(style);
        refresh();
        if(!style.sheet || !style.sheet.cssRules.length) {dispose();return false;}
        document.addEventListener("load",loaded,true);
        document.addEventListener("error",loaded,true);
        return true;
    } catch { dispose();return false; }
}
