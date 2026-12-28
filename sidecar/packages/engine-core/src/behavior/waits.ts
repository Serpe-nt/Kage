/**
 * How a step waits inside a page, for an expression that reads it to begin
 * with. `after(ms, then)` calls once that time is over: by a signal that ends
 * by itself. `frame(then)` calls with the page's next frame: by the first
 * thing an observer says of the document's root, which comes with a frame.
 * `rest()` ends every wait that is still open, and is for when the answer is
 * there: no observer is left behind, and nobody listens to a signal.
 */
export const WAITS = `
  const open = new Set();
  const after = (ms, then) => {
    const signal = AbortSignal.timeout(ms);
    const over = () => { open.delete(stop); then(); };
    const stop = () => signal.removeEventListener('abort', over);
    open.add(stop);
    signal.addEventListener('abort', over, { once: true });
  };
  const frame = (then) => {
    const observer = new IntersectionObserver(() => { stop(); open.delete(stop); then(); });
    const stop = () => observer.disconnect();
    open.add(stop);
    if (document.documentElement) observer.observe(document.documentElement);
  };
  const rest = () => { for (const stop of open) stop(); open.clear(); };
`;
