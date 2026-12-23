(function () {
  "use strict";
  // Runtime of presenton_scene::html::deck_document: what upstream's /pdf-maker page
  // (app/(export)/pdf-maker/PdfMakerPage.tsx) does after React mounted the slides. Ported from
  // upstream's open-source lib/chart-browser.ts, lib/tailwind-browser.ts,
  // components/TemplateV2HtmlSlidePreview.tsx, components/useSmartChartInjection.ts,
  // components/slide-editor/text/text-autofit.ts and text/local-fonts.ts.
  var deck = window.__PRESENTON_DECK__ || {};
  var pending = [];

  // ---- lib/tailwind-browser.ts: ensureTailwindBrowserScript -------------------------------
  var tailwindLoaded = null;
  if (deck.tailwind) {
    var twStyle = document.createElement("style");
    twStyle.type = "text/tailwindcss";
    twStyle.textContent = deck.tailwindStyle;
    twStyle.setAttribute("data-presenton-tailwind-browser-style", "true");
    document.head.appendChild(twStyle);
    var twScript = document.createElement("script");
    twScript.src = deck.tailwind;
    twScript.async = true;
    twScript.setAttribute("data-presenton-tailwind-browser", "true");
    tailwindLoaded = new Promise(function (resolve) {
      twScript.addEventListener("load", resolve, { once: true });
      twScript.addEventListener("error", resolve, { once: true });
    });
    document.head.appendChild(twScript);
  }

  // ---- empty Konva surfaces (slides without renderable ui): Konva clears its canvases ------
  document.querySelectorAll("[data-template-v2-konva-surface] canvas").forEach(function (canvas) {
    var context = canvas.getContext("2d");
    if (context) context.clearRect(0, 0, canvas.width, canvas.height);
  });

  // ---- Smart slides: dangerouslySetInnerHTML (scripts stay inert) -------------------------
  (deck.smart || []).forEach(function (slide) {
    var root = Array.from(document.querySelectorAll("[data-smart-slide-instance]")).find(function (element) {
      return element.getAttribute("data-smart-slide-instance") === slide.instanceId;
    });
    if (root) root.innerHTML = slide.html;
  });

  // ---- lib/chart-browser.ts ------------------------------------------------------------------
  function ensureLocalScript(src, marker, isReady) {
    if (isReady()) return Promise.resolve();
    var script = document.querySelector('script[data-presenton-chart-runtime="' + marker + '"]');
    if (!script) {
      script = document.createElement("script");
      script.src = src;
      script.async = true;
      script.dataset.presentonChartRuntime = marker;
      document.head.appendChild(script);
    }
    return new Promise(function (resolve, reject) {
      if (isReady()) {
        resolve();
        return;
      }
      script.addEventListener("load", function () {
        if (isReady()) {
          resolve();
          return;
        }
        script.remove();
        reject(new Error("Local chart runtime did not initialize: " + src));
      }, { once: true });
      script.addEventListener("error", function () {
        script.remove();
        reject(new Error("Failed to load local chart runtime: " + src));
      }, { once: true });
    });
  }

  function loadChartBrowserRuntime() {
    var existing = window.__PRESENTON_CHART_BROWSER_RUNTIME__;
    if (existing) return existing;
    var runtime = ensureLocalScript(deck.chartScript, "chartjs", function () {
      return typeof window.Chart === "function";
    }).then(function () {
      return ensureLocalScript(deck.datalabelsScript, "datalabels", function () {
        return Boolean(window.ChartDataLabels);
      });
    }).then(function () {
      var Chart = window.Chart;
      var ChartDataLabels = window.ChartDataLabels;
      if (!Chart || !ChartDataLabels) throw new Error("The local Chart.js runtime is incomplete");
      Chart.register(ChartDataLabels);
      return { Chart: Chart, ChartDataLabels: ChartDataLabels };
    });
    window.__PRESENTON_CHART_BROWSER_RUNTIME__ = runtime;
    runtime.catch(function () {
      if (window.__PRESENTON_CHART_BROWSER_RUNTIME__ === runtime) delete window.__PRESENTON_CHART_BROWSER_RUNTIME__;
    });
    return runtime;
  }

  // ---- TemplateV2HtmlSlidePreview.tsx: chart state and hydration ---------------------------
  function chartGlobalState() {
    var existing = window.__PRESENTON_JSON_CHARTS__;
    if (existing) return existing;
    var state = { status: "ready", pending: 0, rendered: 0 };
    window.__PRESENTON_JSON_CHARTS__ = state;
    return state;
  }
  function markChartsPending(count) {
    if (count <= 0) return;
    var state = chartGlobalState();
    state.pending += count;
    state.status = "pending";
    delete state.message;
  }
  function markChartsReady(count) {
    if (count <= 0) return;
    var state = chartGlobalState();
    if (state.status === "error") return;
    state.pending = Math.max(0, state.pending - count);
    state.rendered += count;
    if (state.pending === 0) state.status = "ready";
  }
  function markChartsError(message) {
    var state = chartGlobalState();
    state.pending = 0;
    state.status = "error";
    state.message = message;
  }
  function readNumber(value) {
    var parsed = Number(value);
    return Number.isFinite(parsed) ? parsed : null;
  }
  function readRecord(value) {
    return value && typeof value === "object" && !Array.isArray(value) ? value : {};
  }
  function chartValue(raw) {
    if (typeof raw === "number") return raw;
    var record = readRecord(raw);
    var value = record.y != null ? record.y : record.value != null ? record.value : record.data;
    var numeric = readNumber(value);
    if (numeric != null) return numeric;
    var parsed = readNumber(raw);
    return parsed != null ? parsed : 0;
  }
  function formatChartValue(value) {
    if (!Number.isFinite(value)) return "";
    if (Math.abs(value) >= 1000 && typeof Intl !== "undefined" && Intl.NumberFormat) {
      return Intl.NumberFormat("en", { notation: "compact" }).format(value);
    }
    return Math.abs(value) % 1 === 0 ? String(value) : String(Math.round(value * 10) / 10).replace(/\.0$/, "");
  }
  function formatAxisTick(value) {
    var numeric = Number(value);
    return Number.isFinite(numeric) ? formatChartValue(numeric) : String(value);
  }
  function hydrateScales(scales) {
    Object.values(readRecord(scales)).forEach(function (scaleValue) {
      var scale = readRecord(scaleValue);
      var ticks = readRecord(scale.ticks);
      if (ticks.presentonFormat) {
        ticks.callback = formatAxisTick;
        delete ticks.presentonFormat;
      }
      var radialTicks = readRecord(readRecord(scale.r).ticks);
      if (radialTicks.presentonFormat) {
        radialTicks.callback = formatAxisTick;
        delete radialTicks.presentonFormat;
      }
    });
  }
  function barBorderRadius(rawValue, horizontal, radius) {
    var value = chartValue(rawValue);
    if (horizontal) {
      return value < 0
        ? { bottomLeft: radius, bottomRight: 0, topLeft: radius, topRight: 0 }
        : { bottomLeft: 0, bottomRight: radius, topLeft: 0, topRight: radius };
    }
    return value < 0
      ? { bottomLeft: radius, bottomRight: radius, topLeft: 0, topRight: 0 }
      : { bottomLeft: 0, bottomRight: 0, topLeft: radius, topRight: radius };
  }
  function hydrateBarBorderRadii(config) {
    var datasets = config.data && Array.isArray(config.data.datasets) ? config.data.datasets : [];
    datasets.forEach(function (record) {
      var options = readRecord(record.presentonBarRadius);
      if (!Object.keys(options).length) return;
      var horizontal = Boolean(options.horizontal);
      var radius = readNumber(options.radius);
      if (radius == null) radius = 7;
      record.borderRadius = function (context) {
        return barBorderRadius(context && context.raw, horizontal, radius);
      };
      delete record.presentonBarRadius;
    });
  }
  function hydrateDataLabels(config) {
    var plugins = config.options && config.options.plugins;
    var options = readRecord(plugins && plugins.datalabels);
    if (!Object.keys(options).length) return;
    options.formatter = function (value) {
      return formatChartValue(chartValue(value));
    };
    delete options.presentonOutsideColor;
    delete options.presentonPosition;
  }

  function renderTemplateCharts(element) {
    var canvases = Array.from(element.querySelectorAll("canvas[data-presenton-chart]")).filter(function (canvas) {
      return canvas.getAttribute("data-chart-config");
    });
    if (!canvases.length) {
      element.dataset.presentonCharts = "ready";
      return Promise.resolve();
    }
    var registered = canvases.length;
    element.dataset.presentonCharts = "pending";
    markChartsPending(registered);
    return loadChartBrowserRuntime().then(function (runtime) {
      var Chart = runtime.Chart;
      canvases.forEach(function (canvas) {
        var configText = canvas.getAttribute("data-chart-config");
        if (!configText) return;
        var existing = Chart.getChart(canvas);
        if (existing) existing.destroy();
        var config = JSON.parse(configText);
        config.options = Object.assign({}, config.options || {}, {
          animation: false,
          responsive: false,
          maintainAspectRatio: false,
        });
        hydrateScales(config.options.scales);
        hydrateBarBorderRadii(config);
        hydrateDataLabels(config);
        var chart = new Chart(canvas, config);
        chart.update("none");
        canvas.dataset.presentonChartRendered = "true";
      });
      element.dataset.presentonCharts = "ready";
      markChartsReady(registered);
    }).catch(function (error) {
      element.dataset.presentonCharts = "error";
      markChartsError(error instanceof Error ? error.message : String(error));
      console.error("Failed to render template v2 charts:", error);
    });
  }

  // ---- text-autofit.ts ---------------------------------------------------------------------
  function templateV2TextHeightFits(contentHeight, boxHeight, singleLineHeight) {
    if (!(boxHeight > 0) || !(contentHeight > 0)) return true;
    if (contentHeight <= boxHeight + 0.5) return true;
    if (singleLineHeight > 0 && contentHeight <= singleLineHeight * 1.2) return true;
    return contentHeight <= boxHeight + Math.max(0, singleLineHeight) * 0.25;
  }
  function findTemplateV2TextAutofitScale(check, minScale) {
    if (minScale === undefined) minScale = 0.35;
    var initial = check(1);
    if (initial.wordsFit && initial.heightFits) return 1;
    var largestPassingScale = function (passes) {
      if (!passes(check(minScale))) return null;
      var low = minScale;
      var high = 1;
      for (var step = 0; step < 9; step += 1) {
        var middle = (low + high) / 2;
        if (passes(check(middle))) low = middle;
        else high = middle;
      }
      return low;
    };
    var scale = largestPassingScale(function (r) { return r.wordsFit && r.heightFits; });
    if (scale == null) scale = largestPassingScale(function (r) { return r.wordsFit; });
    if (scale == null) scale = minScale;
    return Math.max(minScale, Math.floor(scale * 1000) / 1000);
  }
  function fitTemplateV2HtmlText(root) {
    var readPx = function (value) {
      if (!/px$/.test(value)) return null;
      var parsed = Number.parseFloat(value);
      return Number.isFinite(parsed) ? parsed : null;
    };
    var stored = function (element, key, current) {
      var saved = element.dataset[key];
      if (saved != null) {
        var parsed = Number.parseFloat(saved);
        return Number.isFinite(parsed) ? parsed : null;
      }
      var value = readPx(current);
      element.dataset[key] = value == null ? "" : String(value);
      return value;
    };
    var shrunk = 0;
    Array.from(root.querySelectorAll("[data-presenton-text-autofit]")).forEach(function (box) {
      var content = box.firstElementChild;
      if (!content) return;
      var descendants = [box].concat(Array.from(content.querySelectorAll("*")))
        .filter(function (element) { return element.style; })
        .map(function (element) {
          return {
            element: element,
            fontSize: stored(element, "presentonFitFontSize", element.style.fontSize),
            letterSpacing: stored(element, "presentonFitLetterSpacing", element.style.letterSpacing),
          };
        })
        .filter(function (entry) { return entry.fontSize != null || entry.letterSpacing != null; });
      var apply = function (scale) {
        descendants.forEach(function (entry) {
          if (entry.fontSize != null) entry.element.style.fontSize = entry.fontSize * scale + "px";
          if (entry.letterSpacing != null) entry.element.style.letterSpacing = entry.letterSpacing * scale + "px";
        });
      };
      apply(1);
      box.removeAttribute("data-presenton-text-fit-scale");
      content.style.overflowWrap = "normal";
      content.style.wordBreak = "normal";
      var restoreWordBreaking = function () {
        content.style.overflowWrap = "";
        content.style.wordBreak = "";
      };
      var boxHeight = box.clientHeight;
      var boxWidth = content.clientWidth;
      if (!descendants.length || !(boxWidth > 0) || !(boxHeight > 0)) {
        restoreWordBreaking();
        return;
      }
      var contentWidth = content.style.width;
      var check = function (scale) {
        apply(scale);
        content.style.width = scale < 1 ? boxWidth * 0.98 + "px" : contentWidth;
        var contentHeight = content.offsetHeight;
        var wordsFit = content.scrollWidth <= content.clientWidth + 0.5;
        if (contentHeight <= boxHeight + 0.5) return { wordsFit: wordsFit, heightFits: true };
        var whiteSpace = content.style.whiteSpace;
        content.style.whiteSpace = "nowrap";
        var singleLineHeight = content.offsetHeight;
        content.style.whiteSpace = whiteSpace;
        return { wordsFit: wordsFit, heightFits: templateV2TextHeightFits(contentHeight, boxHeight, singleLineHeight) };
      };
      var scale = findTemplateV2TextAutofitScale(check);
      var result = check(scale);
      content.style.width = contentWidth;
      if (!result.wordsFit) restoreWordBreaking();
      if (scale < 1) {
        box.setAttribute("data-presenton-text-fit-scale", String(scale));
        shrunk += 1;
      }
    });
    return shrunk;
  }

  // ---- math: KaTeX MathML into the renderer's math spans, when a KaTeX runtime is present --
  function renderMath(element) {
    var katex = window.katex;
    if (!katex || typeof katex.renderToString !== "function") return;
    element.querySelectorAll("span[data-presenton-math]").forEach(function (span) {
      if (span.firstChild) return;
      var label = span.getAttribute("aria-label") || "";
      var prefix = "Mathematical expression: ";
      var latex = label.indexOf(prefix) === 0 ? label.slice(prefix.length) : label;
      try {
        span.innerHTML = katex.renderToString(latex, {
          displayMode: span.style.display === "block",
          output: "mathml",
          strict: "warn",
          throwOnError: false,
          trust: false,
        });
      } catch (error) {
        console.warn("Math rendering failed", error);
      }
    });
  }

  // ---- text/local-fonts.ts: ensureFontOptionLoaded's font loads ---------------------------
  if (document.fonts && document.fonts.load) {
    (deck.fontFamilies || []).forEach(function (family) {
      var escaped = family.replace(/\\/g, "\\\\").replace(/"/g, '\\"');
      ["400 16px \"" + escaped + "\"", "700 16px \"" + escaped + "\""].forEach(function (descriptor) {
        try {
          pending.push(document.fonts.load(descriptor).then(function () {}, function () {}));
        } catch (error) {
          // ignore malformed descriptors, as upstream does
        }
      });
    });
  }

  // ---- Template V2 slides --------------------------------------------------------------------
  var templateSlides = Array.from(document.querySelectorAll('[aria-label="Template v2 slide preview"]'));
  var fitAll = function () {
    templateSlides.forEach(function (element) { fitTemplateV2HtmlText(element); });
  };
  templateSlides.forEach(renderMath);
  fitAll();
  templateSlides.forEach(function (element) {
    pending.push(renderTemplateCharts(element));
  });
  if (document.fonts) {
    pending.push(document.fonts.ready.then(fitAll));
    if (document.fonts.addEventListener) document.fonts.addEventListener("loadingdone", fitAll);
  }

  // ---- useSmartChartInjection.ts -------------------------------------------------------------
  (deck.smart || []).forEach(function (slide) {
    var container = Array.from(document.querySelectorAll("[data-smart-slide-instance]")).find(function (element) {
      return element.getAttribute("data-smart-slide-instance") === slide.instanceId;
    });
    if (!container || !slide.html) return;
    pending.push(loadChartBrowserRuntime().then(function (runtime) {
      var Chart = runtime.Chart;
      container.querySelectorAll("canvas").forEach(function (canvas) {
        var chart = Chart.getChart(canvas);
        if (chart) chart.destroy();
      });
      var rootId = JSON.stringify(slide.instanceId);
      var sourceDocument = new DOMParser().parseFromString(slide.html, "text/html");
      sourceDocument.querySelectorAll("script").forEach(function (source) {
        var sourceCode = source.textContent ? source.textContent.trim() : "";
        if (!sourceCode) return;
        var script = document.createElement("script");
        script.dataset.smartChartInstance = slide.instanceId;
        script.textContent =
          "\n            try {\n              (function () {\n                var rootId = " + rootId + ";\n" +
          "                var root = Array.from(document.querySelectorAll('[data-smart-slide-instance]'))\n" +
          "                  .find(function (element) {\n" +
          "                    return element.getAttribute('data-smart-slide-instance') === rootId;\n" +
          "                  });\n                if (!root) return;\n                var realDocument = document;\n" +
          "                var scopedDocument = Object.create(realDocument);\n" +
          "                scopedDocument.querySelector = root.querySelector.bind(root);\n" +
          "                scopedDocument.querySelectorAll = root.querySelectorAll.bind(root);\n" +
          "                scopedDocument.getElementById = function (id) {\n                  try {\n" +
          "                    var escapedId = window.CSS && CSS.escape\n                      ? CSS.escape(id)\n" +
          "                      : String(id).replace(/([^a-zA-Z0-9_-])/g, '\\\\$1');\n" +
          "                    return root.querySelector('#' + escapedId);\n                  } catch (_) {\n" +
          "                    return null;\n                  }\n                };\n" +
          "                scopedDocument.getElementsByClassName = root.getElementsByClassName.bind(root);\n" +
          "                scopedDocument.getElementsByTagName = root.getElementsByTagName.bind(root);\n" +
          "                scopedDocument.addEventListener = function (type, listener, options) {\n" +
          "                  if (type === 'DOMContentLoaded' && typeof listener === 'function') {\n" +
          "                    queueMicrotask(function () {\n" +
          "                      listener.call(realDocument, new Event('DOMContentLoaded'));\n" +
          "                    });\n                    return;\n                  }\n" +
          "                  return realDocument.addEventListener(type, listener, options);\n                };\n" +
          "                scopedDocument.removeEventListener = realDocument.removeEventListener.bind(realDocument);\n" +
          "                Object.defineProperty(scopedDocument, 'readyState', {\n                  configurable: true,\n" +
          "                  get: function () { return 'complete'; }\n                });\n" +
          "                Object.defineProperty(scopedDocument, 'body', {\n                  configurable: true,\n" +
          "                  get: function () { return root; }\n                });\n" +
          "                (function (document, Chart, ChartDataLabels) {\n                  " + sourceCode + "\n" +
          "                })(scopedDocument, window.Chart, window.ChartDataLabels);\n              })();\n" +
          "            } catch (error) {\n              console.error('Smart slide chart failed to render', error);\n" +
          "            }\n          ";
        document.body.appendChild(script);
      });
      return new Promise(function (resolve) {
        window.requestAnimationFrame(function () {
          container.querySelectorAll("canvas").forEach(function (canvas) {
            var chart = Chart.getChart(canvas);
            if (!chart) return;
            chart.update("none");
            canvas.dataset.presentonChartRendered = "true";
          });
          resolve();
        });
      });
    }).catch(function (error) {
      console.error("Could not initialize Smart slide charts", error);
    }));
  });

  if (tailwindLoaded) pending.push(tailwindLoaded);

  // ---- ready signal --------------------------------------------------------------------------
  var frame = function () {
    return new Promise(function (resolve) { window.requestAnimationFrame(function () { resolve(); }); });
  };
  Promise.all(pending).then(function () {
    return document.fonts ? document.fonts.ready : null;
  }).then(function () {
    fitAll();
    return frame();
  }).then(frame).then(function () {
    document.documentElement.dataset.presentonDeck = "ready";
  });
})();
