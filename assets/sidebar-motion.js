/*
 * Sidebar list motion, ported from `Sidebar.motion.ts` in t3code
 * (https://github.com/pingdotgg/t3code, commit 068f903963fd00922f350e0370b5b27b77294657).
 *
 * MIT License
 *
 * Copyright (c) 2026 T3 Tools Inc.
 *
 * Permission is hereby granted, free of charge, to any person obtaining a copy
 * of this software and associated documentation files (the "Software"), to deal
 * in the Software without restriction, including without limitation the rights
 * to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
 * copies of the Software, and to permit persons to whom the Software is
 * furnished to do so, subject to the following conditions:
 *
 * The above copyright notice and this permission notice shall be included in all
 * copies or substantial portions of the Software.
 *
 * THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
 * IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
 * FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
 * AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
 * LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
 * OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
 * SOFTWARE.
 */

/*
 * Every element with `data-motion-list` is a list whose direct children are
 * rows. The list must be `position: relative` so each row's offsetTop is
 * measured from the list itself. After Dioxus inserts, removes, or reorders
 * rows, kept rows slide from their old place (FLIP), removed rows fade out as
 * inert clones, and new rows fade in. A row that moves to another section is
 * a removal from one list and an insertion into another. Rows that wrap, such
 * as an item's side tabs in a narrow window, also slide sideways.
 *
 * A MutationObserver runs the update in the microtask after Dioxus applies an
 * edit batch, so the new layout is never painted before its animation starts.
 *
 * A `.fold` that opens or closes moves rows with a CSS transition instead, so
 * the recorded layout follows it frame by frame. Otherwise the next update
 * would slide rows from where they were before the fold moved them.
 */
(() => {
  const motionTiming = { duration: 150, easing: "ease-out" };
  const rowTravel = (height) => Math.min(height, 40);
  // Fades clone removed rows and animate clones and entries; intervening layout reads force reflows.
  const MAX_FADED_ROWS_PER_UPDATE = 40;
  const reducedMotion = window.matchMedia("(prefers-reduced-motion: reduce)");
  const ghosts = new WeakSet();
  const lists = new Map();

  const progress = (animation) =>
    animation.playState === "finished" ? 1 : (animation.effect?.getComputedTiming().progress ?? 0);

  const rowsOf = (parent) =>
    Array.from(parent.children).filter((node) => node instanceof HTMLElement && !ghosts.has(node));

  function createListMotion(parent) {
    let positions = null;
    const running = new Map();
    const entering = new Map();
    const exiting = new Map();
    const scroller = parent.closest("[data-motion-scroll]");
    const nested = parent.parentElement?.closest("[data-motion-list]") != null;
    let scrollTop = scroller?.scrollTop ?? 0;
    const trackScroll = () => {
      scrollTop = scroller.scrollTop;
    };
    scroller?.addEventListener("scroll", trackScroll, { passive: true });

    const remainingOffset = (node) => {
      const current = running.get(node);
      const run = current ? current.offset * (1 - progress(current.animation)) : 0;
      const entry = entering.get(node);
      const enter = entry ? entry.travel * (1 - progress(entry.animation)) : 0;
      return run + enter;
    };
    const remainingOffsetX = (node) => {
      const current = running.get(node);
      return current ? current.offsetX * (1 - progress(current.animation)) : 0;
    };
    const clearFades = () => {
      for (const entry of entering.values()) entry.animation.cancel();
      for (const animation of exiting.values()) animation.cancel();
      for (const node of exiting.keys()) node.remove();
      entering.clear();
      exiting.clear();
    };
    const fadeOut = (node, position, travel, shift) => {
      if (position.height === 0) return;
      const clone = node.cloneNode(true);
      for (const element of [clone, ...clone.querySelectorAll("*")]) {
        for (const attribute of Array.from(element.attributes)) {
          // Dioxus finds event targets by `data-dioxus-id`, so a clone must not carry it.
          if (
            (attribute.name === "id" && element.namespaceURI !== "http://www.w3.org/2000/svg") ||
            attribute.name.startsWith("data-dioxus")
          ) {
            element.removeAttribute(attribute.name);
          }
        }
      }
      clone.setAttribute("aria-hidden", "true");
      clone.inert = true;
      Object.assign(clone.style, {
        position: "absolute",
        top: `${position.top + remainingOffset(node) + shift}px`,
        left: `${position.left + remainingOffsetX(node)}px`,
        width: `${position.width}px`,
        height: `${position.height}px`,
        margin: "0",
        boxSizing: "border-box",
        transform: "none",
        transition: "none",
        pointerEvents: "none",
      });
      ghosts.add(clone);
      parent.append(clone);
      const entry = entering.get(node);
      const entryProgress = entry ? progress(entry.animation) : 1;
      const animation = clone.animate(
        [
          { opacity: entryProgress, transform: "translateY(0px)" },
          { opacity: 0, transform: `translateY(${travel}px)` },
        ],
        motionTiming,
      );
      exiting.set(clone, animation);
      animation.addEventListener(
        "finish",
        () => {
          clone.remove();
          exiting.delete(clone);
        },
        { once: true },
      );
    };

    const cancel = (node) => {
      running.get(node)?.animation.cancel();
      running.delete(node);
    };
    const suspend = () => {
      for (const node of running.keys()) cancel(node);
      clearFades();
      positions = null;
    };
    const move = (node, offset, offsetX) => {
      cancel(node);
      const entry = entering.get(node);
      if (entry) entry.travel = 0;
      if (offset === 0 && offsetX === 0 && !entry) return;
      const animation = node.animate(
        [{ transform: `translate(${offsetX}px, ${offset}px)` }, { transform: "translate(0px, 0px)" }],
        motionTiming,
      );
      running.set(node, { animation, offset, offsetX });
      animation.addEventListener(
        "finish",
        () => {
          if (running.get(node)?.animation === animation) running.delete(node);
        },
        { once: true },
      );
    };

    return {
      /** Reads the rows' new layout. `null` when the list is not rendered. */
      measure() {
        // A hidden list reports zero offsets, which would make the first pass after it shows
        // animate every row. A list in a closed fold has offsets, but no row to see move.
        if (parent.getClientRects().length === 0 || getComputedStyle(parent).visibility === "hidden") {
          suspend();
          return null;
        }
        const next = new Map(
          rowsOf(parent).map((node) => [
            node,
            {
              top: node.offsetTop,
              left: node.offsetLeft,
              width: node.offsetWidth,
              height: node.offsetHeight,
            },
          ]),
        );
        let fadeCount = 0;
        if (positions !== null) {
          for (const [node, position] of positions) {
            if (!next.has(node) && position.height > 0) fadeCount++;
          }
          for (const [node, position] of next) {
            if (!positions.has(node) && position.height > 0) fadeCount++;
          }
        }
        // Read scroll metrics during the read phase so apply() stays write-only.
        let shift = 0;
        let nextScrollTop = scrollTop;
        if (scroller !== null) {
          const currentScrollTop = scroller.scrollTop;
          if (!nested) {
            const max = scroller.scrollHeight - scroller.clientHeight;
            if (scrollTop > max && currentScrollTop >= max - 1) shift = currentScrollTop - scrollTop;
          }
          nextScrollTop = currentScrollTop;
        }
        return { next, fadeCount, shift, nextScrollTop };
      },

      /** Animates from the last recorded layout to `next` and records `next`. */
      apply(plan, animate) {
        const { next, shift, nextScrollTop } = plan;
        const shouldAnimate = animate && positions !== null;
        const movedDelta = new Map();
        const movedX = new Map();
        const nextOrder = [...next.keys()];
        const oldOrder = positions === null ? [] : [...positions.keys()];
        const ridingDelta = (order, index, retained) => {
          for (let cursor = index - 1; cursor >= 0; cursor--) {
            const node = order[cursor];
            const delta = movedDelta.get(node);
            if (delta !== undefined) return delta;
            if (retained(node)) return remainingOffset(node);
          }
          return undefined;
        };
        if (!shouldAnimate) clearFades();
        else {
          for (const [node, position] of next) {
            const previous = positions.get(node);
            if (previous === undefined) continue;
            const movedSideways = previous.left !== position.left;
            if (previous.top + shift === position.top && !movedSideways) continue;
            movedDelta.set(node, previous.top + remainingOffset(node) - position.top + shift);
            movedX.set(node, previous.left + remainingOffsetX(node) - position.left);
          }
          let oldIndex = 0;
          for (const [node, position] of positions) {
            const index = oldIndex++;
            if (next.has(node)) continue;
            const delta = ridingDelta(oldOrder, index, (n) => next.has(n));
            fadeOut(node, position, delta === undefined ? rowTravel(position.height) : -delta, shift);
          }
        }
        for (const [node, entry] of entering) {
          if (!next.has(node)) {
            entry.animation.cancel();
            entering.delete(node);
          }
        }
        for (const node of running.keys()) {
          if (!shouldAnimate || !next.has(node)) cancel(node);
        }
        if (shouldAnimate) {
          for (const [index, node] of nextOrder.entries()) {
            const position = next.get(node);
            if (!positions.has(node)) {
              if (position.height > 0) {
                const delta = ridingDelta(nextOrder, index, (n) => positions.has(n));
                const travel = delta === undefined ? -rowTravel(position.height) : delta;
                const animation = node.animate(
                  [
                    { opacity: 0, transform: `translateY(${travel}px)` },
                    { opacity: 1, transform: "translateY(0px)" },
                  ],
                  motionTiming,
                );
                entering.set(node, { animation, travel });
                animation.addEventListener(
                  "finish",
                  () => {
                    if (entering.get(node)?.animation === animation) entering.delete(node);
                  },
                  { once: true },
                );
              }
              continue;
            }
            const delta = movedDelta.get(node);
            if (delta !== undefined) move(node, delta, movedX.get(node));
          }
        }
        positions = next;
        if (scroller !== null) scrollTop = nextScrollTop;
      },

      /** Records the layout as it is, leaving running animations alone. */
      record() {
        const plan = this.measure();
        if (plan === null) return;
        positions = plan.next;
        scrollTop = plan.nextScrollTop;
      },

      dispose() {
        suspend();
        scroller?.removeEventListener("scroll", trackScroll);
      },
    };
  }

  /** Measures every list, then animates all of them or none. */
  function update(animate) {
    for (const [element, motion] of lists) {
      if (!element.isConnected) {
        motion.dispose();
        lists.delete(element);
      }
    }
    const plans = [];
    let fadeCount = 0;
    for (const element of document.querySelectorAll("[data-motion-list]")) {
      let motion = lists.get(element);
      if (motion === undefined) {
        motion = createListMotion(element);
        lists.set(element, motion);
      }
      const plan = motion.measure();
      if (plan === null) continue;
      plans.push([motion, plan]);
      fadeCount += plan.fadeCount;
    }
    const shouldAnimate = animate && !reducedMotion.matches && fadeCount <= MAX_FADED_ROWS_PER_UPDATE;
    for (const [motion, plan] of plans) motion.apply(plan, shouldAnimate);
  }

  const isFold = (animation) =>
    animation instanceof CSSTransition && animation.transitionProperty === "grid-template-rows";
  let foldFrame = 0;
  const trackFolds = () => {
    foldFrame = 0;
    for (const motion of lists.values()) motion.record();
    if (document.getAnimations().some(isFold)) foldFrame = requestAnimationFrame(trackFolds);
  };

  const allGhosts = (nodes) => {
    for (const node of nodes) {
      if (!ghosts.has(node)) return false;
    }
    return true;
  };
  const onlyGhosts = (record) => allGhosts(record.addedNodes) && allGhosts(record.removedNodes);
  const containsList = (nodes) => {
    for (const node of nodes) {
      if (node instanceof Element && (node.matches("[data-motion-list]") || node.querySelector("[data-motion-list]"))) {
        return true;
      }
    }
    return false;
  };
  const touchesList = (record) =>
    (record.target instanceof Element && record.target.closest("[data-motion-list]") !== null) ||
    containsList(record.addedNodes) ||
    containsList(record.removedNodes);

  // Only rows entering, leaving, or reordering animate. A change inside a row,
  // such as an item expanding, records the new layout without moving rows.
  const changesRows = (record) => record.target instanceof Element && record.target.matches("[data-motion-list]");

  const start = () => {
    new MutationObserver((records) => {
      let relevant = false;
      let animate = false;
      for (const record of records) {
        if (onlyGhosts(record) || !touchesList(record)) continue;
        relevant = true;
        if (changesRows(record)) animate = true;
      }
      if (relevant) update(animate);
    }).observe(document.body, { childList: true, subtree: true });
    document.addEventListener("transitionrun", (event) => {
      if (event.propertyName === "grid-template-rows" && foldFrame === 0) trackFolds();
    });
    // A resize can rewrap rows; record the new layout without animating it.
    let resizeFrame = 0;
    window.addEventListener(
      "resize",
      () => {
        if (resizeFrame !== 0) return;
        resizeFrame = requestAnimationFrame(() => {
          resizeFrame = 0;
          update(false);
        });
      },
      { passive: true },
    );
    update(false);
  };
  if (document.body === null) document.addEventListener("DOMContentLoaded", start, { once: true });
  else start();
})();
