/*
 * Tooltips for any element with `data-tip`, shown beside it after a short
 * hover or at once on keyboard focus. `data-tip-side` picks the side (top,
 * right, bottom or left; top by default) and the tooltip flips to the
 * opposite side when it would leave the window. One fixed element serves
 * every trigger, so the outline's scroll area cannot clip it.
 *
 * Once a tooltip has shown, moving to another trigger shows the next one at
 * once, as t3code's shared tooltip does.
 */
(() => {
  const OPEN_DELAY_MS = 400;
  const WARM_MS = 300;
  const OFFSET = 4;
  const MARGIN = 6;
  const flipped = { top: "bottom", bottom: "top", left: "right", right: "left" };

  let tip = null;
  let anchor = null;
  let pending = null;
  let openTimer = 0;
  let closedAt = 0;

  const fits = (rect) =>
    rect.left >= MARGIN &&
    rect.top >= MARGIN &&
    rect.right <= window.innerWidth - MARGIN &&
    rect.bottom <= window.innerHeight - MARGIN;

  const place = (target, side, width, height) => {
    const box = target.getBoundingClientRect();
    const centerX = box.left + box.width / 2 - width / 2;
    const centerY = box.top + box.height / 2 - height / 2;
    const origin = {
      top: [centerX, box.top - OFFSET - height],
      bottom: [centerX, box.bottom + OFFSET],
      left: [box.left - OFFSET - width, centerY],
      right: [box.right + OFFSET, centerY],
    }[side];
    const [left, top] = origin;
    return { left, top, right: left + width, bottom: top + height };
  };

  const clamp = (value, max) => Math.min(Math.max(value, MARGIN), Math.max(MARGIN, max - MARGIN));

  const show = (target) => {
    clearTimeout(openTimer);
    pending = null;
    if (!target.isConnected) return;
    anchor = target;
    tip.textContent = target.dataset.tip;
    // Unscaled size: the tooltip scales in, which would skew a bounding rect.
    const width = tip.offsetWidth;
    const height = tip.offsetHeight;
    const wanted = flipped[target.dataset.tipSide] ? target.dataset.tipSide : "top";
    let rect = place(target, wanted, width, height);
    if (!fits(rect)) {
      const other = place(target, flipped[wanted], width, height);
      if (fits(other)) rect = other;
    }
    tip.style.left = `${clamp(rect.left, window.innerWidth - width)}px`;
    tip.style.top = `${clamp(rect.top, window.innerHeight - height)}px`;
    tip.dataset.visible = "";
  };

  const hide = () => {
    if (anchor === null && pending === null) return;
    clearTimeout(openTimer);
    pending = null;
    if (anchor !== null) closedAt = performance.now();
    anchor = null;
    delete tip.dataset.visible;
  };

  const schedule = (target) => {
    if (performance.now() - closedAt < WARM_MS) {
      show(target);
      return;
    }
    pending = target;
    openTimer = setTimeout(() => show(target), OPEN_DELAY_MS);
  };

  const triggerOf = (node) => (node instanceof Element ? node.closest("[data-tip]") : null);

  const start = () => {
    tip = document.createElement("div");
    tip.className = "tooltip";
    tip.setAttribute("role", "tooltip");
    document.body.append(tip);

    document.addEventListener("pointerover", (event) => {
      const target = triggerOf(event.target);
      if (target === null || target === anchor || target === pending) return;
      hide();
      schedule(target);
    });
    document.addEventListener("pointerout", (event) => {
      const target = triggerOf(event.target);
      if (target === null || target.contains(event.relatedTarget)) return;
      hide();
    });
    document.addEventListener("focusin", (event) => {
      const target = triggerOf(event.target);
      if (target !== null && target.matches(":focus-visible")) show(target);
    });
    document.addEventListener("focusout", hide);
    // An action can remove its own trigger, which then never reports pointerout.
    document.addEventListener("pointerdown", hide, true);
    document.addEventListener("keydown", hide, true);
    document.addEventListener("scroll", hide, { capture: true, passive: true });
    window.addEventListener("blur", hide);
  };
  if (document.body === null) document.addEventListener("DOMContentLoaded", start, { once: true });
  else start();
})();
