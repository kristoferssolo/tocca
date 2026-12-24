/*
 * The divider between the list and the request in Needs attention. Dragging
 * it, or pressing an arrow key, Home, or End on it, sets the list's width;
 * Enter or a double click goes back to the default. The width is a share of
 * the view, so it holds while the window resizes, and lasts across restarts.
 *
 * Listeners sit on the document, as the divider comes and goes with the view.
 * The stylesheet owns the default and keeps both sides usable.
 */
(() => {
  const KEY = "tocca.attention-split";
  const WIDTH = "--attention-list";
  const STEP = 16;
  const root = document.documentElement;

  const dividerOf = (event) => (event.target instanceof Element ? event.target.closest("[data-split]") : null);

  const store = (value) => {
    try {
      if (value === null) localStorage.removeItem(KEY);
      else localStorage.setItem(KEY, value);
    } catch {
      /* The width then lasts until the app closes. */
    }
  };

  const stored = () => {
    try {
      return Number.parseFloat(localStorage.getItem(KEY));
    } catch {
      return Number.NaN;
    }
  };

  const listWidth = (divider) => divider.previousElementSibling?.getBoundingClientRect().width ?? 0;

  const report = (divider, width = listWidth(divider), total = divider.parentElement?.clientWidth ?? 0) => {
    if (total > 0) divider.setAttribute("aria-valuenow", String(Math.round((100 * width) / total)));
  };

  /* Sets the width, then stores what the stylesheet's limits left of it, so
     dragging back from past a limit takes effect at once. */
  const resize = (divider, pixels) => {
    const parent = divider.parentElement;
    if (parent === null) return;
    const total = parent.clientWidth;
    if (total === 0) return;
    const set = (width) => root.style.setProperty(WIDTH, `${((100 * width) / total).toFixed(2)}%`);
    set(Math.max(0, Math.min(pixels, total)));
    const clamped = listWidth(divider);
    set(clamped);
    report(divider, clamped, total);
  };

  const save = () => store(root.style.getPropertyValue(WIDTH) || null);

  const reset = (divider) => {
    root.style.removeProperty(WIDTH);
    store(null);
    report(divider);
  };

  const initial = stored();
  if (initial > 0 && initial < 100) root.style.setProperty(WIDTH, `${initial}%`);

  document.addEventListener("pointerdown", (event) => {
    const divider = dividerOf(event);
    if (divider === null || event.button !== 0 || divider.parentElement === null) return;
    event.preventDefault();
    divider.focus({ preventScroll: true });
    divider.setPointerCapture(event.pointerId);
    divider.dataset.dragging = "";
    const offset = event.clientX - divider.getBoundingClientRect().left;
    let frame = 0;
    let pendingX = null;
    const flush = () => {
      frame = 0;
      if (pendingX === null || divider.parentElement === null) return;
      const clientX = pendingX;
      pendingX = null;
      resize(divider, clientX - offset - divider.parentElement.getBoundingClientRect().left);
    };
    const drag = (move) => {
      pendingX = move.clientX;
      if (frame === 0) frame = requestAnimationFrame(flush);
    };
    const stop = () => {
      divider.removeEventListener("pointermove", drag);
      divider.removeEventListener("lostpointercapture", stop);
      if (frame !== 0) {
        cancelAnimationFrame(frame);
        flush();
      }
      delete divider.dataset.dragging;
      save();
    };
    divider.addEventListener("pointermove", drag);
    divider.addEventListener("lostpointercapture", stop);
  });

  document.addEventListener("dblclick", (event) => {
    const divider = dividerOf(event);
    if (divider !== null) reset(divider);
  });

  document.addEventListener("focusin", (event) => {
    const divider = dividerOf(event);
    if (divider !== null) report(divider);
  });

  document.addEventListener("keydown", (event) => {
    const divider = dividerOf(event);
    if (divider === null || divider.parentElement === null || event.metaKey || event.ctrlKey || event.altKey) return;
    const width = listWidth(divider);
    const target = {
      ArrowLeft: width - STEP,
      ArrowRight: width + STEP,
      Home: 0,
      End: divider.parentElement.clientWidth,
    }[event.key];
    if (target !== undefined) {
      resize(divider, target);
      save();
    } else if (event.key === "Enter") {
      reset(divider);
    } else {
      return;
    }
    event.preventDefault();
  });
})();
