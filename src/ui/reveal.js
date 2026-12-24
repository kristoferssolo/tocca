/* Scrolls `element` into its scroller, only as far as it needs, and keeps it
   in view while the folds around it open and close. That takes 220ms, set on
   `.fold` in tailwind.css. A later call takes over from one still running. */
// oxlint-disable-next-line no-unused-vars
const reveal = (element) => {
  const turn = {};
  window.revealing = turn;
  const until = performance.now() + 300;
  const follow = () => {
    if (window.revealing !== turn) return;
    element.scrollIntoView({ block: "nearest" });
    if (performance.now() < until) requestAnimationFrame(follow);
  };
  follow();
};
