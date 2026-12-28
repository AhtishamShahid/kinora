import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import test from "node:test";
import { mergeAttributes } from "@tiptap/core";
import katex from "katex";

test("imported attribute objects cannot introduce inherited executable attributes", () => {
  const input = JSON.parse('{"class":"slide-run","data-slide-run-style":"true","__proto__":{"src":"x-invalid://canary","onerror":"alert(1)"}}');
  const attributes = mergeAttributes(input);
  const serialized = Object.create(null);
  // ProseMirror's DOM serializer enumerates inherited attributes as well.
  for (const key in attributes) serialized[key] = attributes[key];
  assert.equal(serialized.src, undefined);
  assert.equal(serialized.onerror, undefined);
  assert.equal(serialized.class, "slide-run");
  assert.equal(serialized["data-slide-run-style"], "true");
});

test("math rendering ignores inherited trust permissions", () => {
  const options = Object.create({ trust: true });
  options.throwOnError = false;
  const html = katex.renderToString("\\href{javascript:alert(1)}{unsafe}", options);
  assert.doesNotMatch(html, /href=["']javascript:/i);
  assert.match(katex.renderToString("\\frac{x^2}{2}", { trust: false }), /<math/);
});

test("Markdown attribute tokenizers bound repeated invalid keys and preserve valid attributes", () => {
  for (const mode of ["atom", "block", "inline"]) {
    const probe = spawnSync(process.execPath, ["--input-type=module", "-e", `
      import assert from 'node:assert/strict';
      import {createAtomBlockMarkdownSpec,createBlockMarkdownSpec,createInlineMarkdownSpec} from '@tiptap/core';
      const mode=${JSON.stringify(mode)};
      const spec=(mode==='atom'?createAtomBlockMarkdownSpec:mode==='block'?createBlockMarkdownSpec:createInlineMarkdownSpec)({nodeName:'control',selfClosing:true});
      const wrap=a=>mode==='atom'?':::control {'+a+'} :::':mode==='block'?':::control {'+a+'}\\ncontent\\n:::':'[control '+a+']';
      const lexer={blockTokens:()=>[],inlineTokens:()=>[]};
      const token=spec.markdownTokenizer.tokenize(wrap(mode==='inline'?'x'.repeat(100000):'__QUOTED_0'.repeat(12000)+'__QUOTED_0__'),[],lexer);
      assert.ok(token);
      const valid=spec.markdownTokenizer.tokenize(wrap('title="valid control"'),[],lexer);
      assert.equal(valid.attributes.title,'valid control');
    `], { encoding: "utf8", timeout: 3000 });
    assert.equal(probe.status, 0, `${mode}: ${probe.error || probe.stderr}`);
  }
});
