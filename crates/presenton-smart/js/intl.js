// `Intl.NumberFormat` and `Number.prototype.toLocaleString` for the en-US locale (what headless
// Chromium runs with); QuickJS has no `Intl`. Anything else calls `unsupported`, which records a
// coverage gap and throws, so the slide goes to the browser instead of showing a wrong label.
(function (unsupported) {
  "use strict";
  const SYMBOLS = { USD: "$", EUR: "€", GBP: "£", JPY: "¥", INR: "₹", CNY: "CN¥", KRW: "₩", BRL: "R$", CAD: "CA$", AUD: "A$", MXN: "MX$", NZD: "NZ$", HKD: "HK$", TWD: "NT$", ILS: "₪", VND: "₫", PHP: "₱" };
  const NO_DECIMALS = new Set(["JPY", "KRW", "VND"]);
  const PLAIN = new Set(["CHF", "SEK", "NOK", "DKK", "PLN", "CZK", "ZAR", "SGD", "AED", "SAR", "TRY", "RUB", "THB", "MYR"]);
  const SHORT = ["", "K", "M", "B", "T"];
  const LONG = ["", " thousand", " million", " billion", " trillion"];
  const KNOWN = new Set(["style", "currency", "currencyDisplay", "notation", "compactDisplay", "useGrouping", "signDisplay", "minimumIntegerDigits", "minimumFractionDigits", "maximumFractionDigits", "minimumSignificantDigits", "maximumSignificantDigits", "localeMatcher"]);

  /** Decimal digits of `v` > 0 (its shortest representation) as `0.d1d2d3… × 10^exp`. */
  function decimal(v) {
    const m = /^(\d+)(?:\.(\d+))?(?:e([+-]\d+))?$/.exec(String(v));
    let digits = m[1] + (m[2] || "");
    let exp = m[1].length + Number(m[3] || 0);
    const lead = /^0*/.exec(digits)[0].length;
    digits = digits.slice(lead).replace(/0+$/, "");
    exp -= lead;
    return digits ? { digits, exp } : { digits: "", exp: 0 };
  }
  /** Keep `count` digits, rounding half away from zero. */
  function keep(d, count) {
    if (count >= d.digits.length) return d;
    if (count < 0) return { digits: "", exp: 0 };
    const up = d.digits.charCodeAt(count) >= 53;
    let head = d.digits.slice(0, count).split("").map(Number);
    let exp = d.exp;
    if (up) {
      let i = count - 1;
      while (i >= 0 && head[i] === 9) head[i--] = 0;
      if (i >= 0) head[i] += 1;
      else { head.unshift(1); exp += 1; }
    }
    const digits = head.join("").replace(/0+$/, "");
    return digits ? { digits, exp } : { digits: "", exp: 0 };
  }
  function parts(d, minFraction) {
    const whole = d.exp > 0 ? d.digits.slice(0, d.exp).padEnd(d.exp, "0") : "0";
    const fraction = d.exp > 0 ? d.digits.slice(d.exp) : d.digits && "0".repeat(-d.exp) + d.digits;
    return [whole, fraction.padEnd(minFraction, "0")];
  }
  function count(value, low, high, name) {
    if (value === undefined) return undefined;
    const n = Number(value);
    if (!Number.isFinite(n) || n < low || n > high) throw new RangeError(name + " value is out of range.");
    return Math.floor(n);
  }

  class NumberFormat {
    constructor(locales, options) {
      const locale = Array.isArray(locales) ? locales[0] : locales;
      if (locale !== undefined && locale !== "en-US" && locale !== "en") unsupported("number format for locale " + locale);
      const o = Object.assign({}, options);
      for (const key of Object.keys(o)) if (o[key] !== undefined && !KNOWN.has(key)) unsupported("number format option " + key);
      this.style = o.style === undefined ? "decimal" : String(o.style);
      if (!["decimal", "percent", "currency"].includes(this.style)) unsupported("number format style " + this.style);
      this.notation = o.notation === undefined ? "standard" : String(o.notation);
      if (!["standard", "compact", "scientific"].includes(this.notation)) unsupported("number notation " + this.notation);
      this.names = o.compactDisplay === "long" ? LONG : SHORT;
      this.sign = o.signDisplay === undefined ? "auto" : String(o.signDisplay);
      if (!["auto", "always", "never", "exceptZero"].includes(this.sign)) unsupported("number format sign display " + this.sign);
      this.grouping = o.useGrouping === undefined || o.useGrouping === true || o.useGrouping === "auto" ? "auto" : o.useGrouping === false ? "off" : String(o.useGrouping);
      if (this.grouping === "always") this.grouping = "auto";
      else if (!["auto", "off", "min2"].includes(this.grouping)) unsupported("number grouping " + this.grouping);
      if (this.notation === "compact" && this.grouping === "auto") this.grouping = "min2";
      this.prefix = "";
      let digits = this.style === "percent" ? [0, 0] : [0, 3];
      if (this.style === "currency") {
        if (o.currency === undefined) throw new TypeError("Currency code is required with currency style.");
        const code = String(o.currency).toUpperCase();
        if (o.currencyDisplay === "code" || (o.currencyDisplay !== "narrowSymbol" && PLAIN.has(code))) this.prefix = code + "\u00a0";
        else if (o.currencyDisplay === undefined || o.currencyDisplay === "symbol" || code === "USD") this.prefix = SYMBOLS[code] || unsupported("currency " + code);
        else unsupported("currency display " + o.currencyDisplay);
        digits = NO_DECIMALS.has(code) ? [0, 0] : [2, 2];
      }
      this.integer = count(o.minimumIntegerDigits, 1, 21, "minimumIntegerDigits") || 1;
      let min = count(o.minimumFractionDigits, 0, 100, "minimumFractionDigits");
      let max = count(o.maximumFractionDigits, 0, 100, "maximumFractionDigits");
      const minS = count(o.minimumSignificantDigits, 1, 21, "minimumSignificantDigits");
      const maxS = count(o.maximumSignificantDigits, 1, 21, "maximumSignificantDigits");
      this.compactRounding = this.notation === "compact" && [min, max, minS, maxS].every((v) => v === undefined);
      if (this.compactRounding) digits = [0, 0];
      if (minS !== undefined || maxS !== undefined) {
        this.significant = [minS === undefined ? 1 : minS, maxS === undefined ? 21 : maxS];
        if (this.significant[0] > this.significant[1]) throw new RangeError("maximumSignificantDigits value is out of range.");
      }
      if (min === undefined && max === undefined) [min, max] = digits;
      else if (min === undefined) min = Math.min(digits[0], max);
      else if (max === undefined) max = Math.max(digits[1], min);
      else if (min > max) throw new RangeError("maximumFractionDigits value is out of range.");
      this.min = min;
      this.max = max;
      this.format = this.format.bind(this);
    }
    round(d) {
      if (this.significant) return keep(d, this.significant[1]);
      if (this.compactRounding) return keep(d, Math.max(2, d.exp));
      return keep(d, d.exp + this.max);
    }
    text(d) {
      let min = this.compactRounding ? 0 : this.min;
      if (this.significant) min = Math.max(0, this.significant[0] - Math.max(d.exp, d.digits ? d.exp : 1));
      let [whole, fraction] = parts(d, min);
      whole = whole.padStart(this.integer, "0");
      if (this.grouping !== "off" && whole.length >= (this.grouping === "min2" ? 5 : 4)) whole = whole.replace(/\B(?=(\d{3})+$)/g, ",");
      return fraction ? whole + "." + fraction : whole;
    }
    format(value) {
      if (typeof value === "bigint") unsupported("number format of a BigInt");
      const v = Number(value);
      const suffix = this.style === "percent" ? "%" : "";
      let negative = v < 0 || Object.is(v, -0);
      let zero = false;
      let body;
      if (Number.isNaN(v)) { body = "NaN"; negative = false; }
      else if (!Number.isFinite(v)) body = "∞";
      else {
        let d = decimal(Math.abs(v));
        if (this.style === "percent" && d.digits) d = { digits: d.digits, exp: d.exp + 2 };
        let tail = "";
        if (this.notation === "scientific") {
          let power = d.digits ? d.exp - 1 : 0;
          let r = this.round({ digits: d.digits, exp: d.digits ? 1 : 0 });
          if (r.exp > 1) { power += r.exp - 1; r = { digits: r.digits, exp: 1 }; }
          d = r;
          tail = "E" + power;
        } else if (this.notation === "compact") {
          const scale = (e) => Math.min(4, Math.max(0, Math.floor((e - 1) / 3)));
          let k = scale(d.exp);
          let r = this.round({ digits: d.digits, exp: d.digits ? d.exp - 3 * k : 0 });
          if (scale(r.exp + 3 * k) !== k) {
            k = scale(r.exp + 3 * k);
            r = this.round({ digits: d.digits, exp: d.exp - 3 * k });
          }
          d = r;
          tail = this.names[k];
        } else d = this.round(d);
        zero = !d.digits;
        body = this.text(d) + tail;
      }
      let sign = negative ? "-" : "";
      if (this.sign === "never") sign = "";
      else if (this.sign === "always" && !negative) sign = "+";
      else if (this.sign === "exceptZero") sign = zero || body === "NaN" ? "" : negative ? "-" : "+";
      // ICU puts the space after a letter code only in front of digits.
      const prefix = /^\d/.test(body) ? this.prefix : this.prefix.trimEnd();
      return sign + prefix + body + suffix;
    }
    formatToParts() { return unsupported("Intl.NumberFormat.formatToParts"); }
    resolvedOptions() { return { locale: "en-US", style: this.style, notation: this.notation, minimumFractionDigits: this.min, maximumFractionDigits: this.max }; }
  }

  // `Intl.NumberFormat(...)` works without `new`.
  const Callable = new Proxy(NumberFormat, { apply: (target, _this, args) => new target(...args) });
  const missing = (name) => new Proxy(function () {}, { apply: () => unsupported(name), construct: () => unsupported(name) });
  globalThis.Intl = { NumberFormat: Callable, DateTimeFormat: missing("Intl.DateTimeFormat"), PluralRules: missing("Intl.PluralRules"), RelativeTimeFormat: missing("Intl.RelativeTimeFormat"), ListFormat: missing("Intl.ListFormat") };
  Number.prototype.toLocaleString = function (locales, options) { return new NumberFormat(locales, options).format(Number(this)); };
  for (const name of ["toLocaleString", "toLocaleDateString", "toLocaleTimeString"]) {
    Date.prototype[name] = () => unsupported("Date." + name);
  }
})
