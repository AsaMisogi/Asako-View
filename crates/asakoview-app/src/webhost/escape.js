// 只记录本页最近一次真实 Esc 的归属；不读表单内容，也不向宿主发消息。
(scripts) => {
  let pending, bubbled;
  const layers = 'dialog[open],:popover-open,[aria-modal=true],[role=dialog],[role=alertdialog],[role=menu],[role=listbox]';
  const editing = el => el.isContentEditable ||
    el.matches?.('input,textarea,select,iframe,[role=textbox],[role=combobox],[aria-expanded=true]');
  const blocked = () => {
    if (document.fullscreenElement) return true;
    for (let el = document.activeElement; el; el = el.shadowRoot?.activeElement) {
      if (editing(el)) return true;
    }
    for (const el of document.querySelectorAll(layers)) {
      if (el.getClientRects().length && getComputedStyle(el).visibility === 'visible') return true;
    }
    return false;
  };
  if (scripts) {
    window.addEventListener('keydown', e => {
      if (!e.isTrusted || e.key !== 'Escape' || e.repeat) return;
      pending = bubbled = null;
      if (!e.isComposing && !e.composedPath().some(editing) && !blocked()) pending = e;
    }, true);
    window.addEventListener('keydown', e => {
      if (e === pending) bubbled = e;
    });
    window.addEventListener('blur', () => { pending = bubbled = null; });
  }
  Object.defineProperty(window, '__asakoTakeEscape', { value() {
    const e = bubbled;
    pending = bubbled = null;
    // 禁用页面脚本时事件监听器不运行，只能在宿主的原生按键回调后复核当前 DOM。
    return (!scripts || !!e && !e.defaultPrevented) && document.hasFocus() && !blocked();
  }});
}
