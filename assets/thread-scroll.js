/*
 * Where the thread panel opens each thread. A thread opened for the first
 * time starts at the top; after that it opens where the user left it, or at
 * the last message when they never scrolled it or left it at the end. The
 * panel marks its scroll area with `data-scroll-key`, the selected thread's
 * id. Positions persist in localStorage, and in memory when it is missing.
 */
(() => {
  const STORAGE_KEY = "tocca.thread-scroll";
  const END = "end";
  const END_SLACK_PX = 8;
  const SAVE_DELAY_MS = 300;

  const load = () => {
    try {
      return JSON.parse(localStorage.getItem(STORAGE_KEY)) ?? {};
    } catch {
      return {};
    }
  };
  const positions = load();
  let saveTimer = 0;
  const save = () => {
    clearTimeout(saveTimer);
    saveTimer = setTimeout(() => {
      try {
        localStorage.setItem(STORAGE_KEY, JSON.stringify(positions));
      } catch {
        // Positions stay in memory for this session.
      }
    }, SAVE_DELAY_MS);
  };

  // The thread whose position is applied, and the scrollTop that applying it
  // set, so the scroll event it causes is not taken for the user's.
  let shown = null;
  let applied = null;

  const restore = () => {
    const panel = document.querySelector("[data-scroll-key]");
    const key = panel?.dataset.scrollKey ?? null;
    if (key === shown) {
      return;
    }
    shown = key;
    if (panel === null) {
      return;
    }
    const end = panel.scrollHeight - panel.clientHeight;
    const saved = positions[key];
    if (saved === undefined) {
      positions[key] = END;
      save();
    }
    panel.scrollTop = saved === undefined ? 0 : saved === END ? end : Math.min(saved, end);
    applied = panel.scrollTop;
  };

  document.addEventListener(
    "scroll",
    (event) => {
      const panel = event.target;
      if (!(panel instanceof Element) || panel.dataset.scrollKey !== shown) {
        return;
      }
      if (applied !== null && Math.abs(panel.scrollTop - applied) < 1) {
        return;
      }
      applied = null;
      const atEnd = panel.scrollHeight - panel.clientHeight - panel.scrollTop <= END_SLACK_PX;
      positions[shown] = atEnd ? END : Math.round(panel.scrollTop);
      save();
    },
    true,
  );

  // Dioxus applies a render's changes in one batch, so this runs once the
  // new thread's messages are in place.
  const start = () => {
    restore();
    new MutationObserver(restore).observe(document.body, {
      childList: true,
      subtree: true,
      attributes: true,
      attributeFilter: ["data-scroll-key"],
    });
  };
  if (document.body === null) {
    document.addEventListener("DOMContentLoaded", start, { once: true });
  } else {
    start();
  }
})();
