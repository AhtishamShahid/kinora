// The few browser objects the vendored Tailwind browser build touches, around one fixed
// document: its `text/tailwindcss` style sheets and the class names of its elements.
// Rust sets `__input` ({styles, classes}) before the build runs and reads `__output()` after
// the job queue is empty.
(function () {
  "use strict";
  const input = JSON.parse(globalThis.__input);
  const output = { textContent: "" };
  const styles = input.styles.map((textContent) => ({ textContent }));
  const elements = [{ classList: input.classes }];
  globalThis.window = globalThis;
  globalThis.MutationObserver = class { observe() {} disconnect() {} takeRecords() { return []; } };
  globalThis.Node = { ELEMENT_NODE: 1 };
  globalThis.performance = { now: () => 0, mark() {}, measure() {} };
  globalThis.document = {
    documentElement: {},
    head: { append() {} },
    createElement: () => output,
    querySelectorAll: (selector) => (selector === "[class]" ? elements : styles),
  };
  globalThis.__output = () => output.textContent;
})();
