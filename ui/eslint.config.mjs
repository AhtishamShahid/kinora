import js from "@eslint/js";
import reactHooks from "eslint-plugin-react-hooks";
import tseslint from "typescript-eslint";

export default tseslint.config(
  { ignores: ["dist/**", "node_modules/**"] },
  js.configs.recommended,
  ...tseslint.configs.recommended,
  { linterOptions: { reportUnusedDisableDirectives: "off" } },
  {
    plugins: {
      "react-hooks": reactHooks,
      // Upstream's sources have comments that turn this rule off.
      "@next/next": { rules: { "no-img-element": { create: () => ({}) } } },
    },
  },
  {
    files: ["**/*.{ts,tsx}"],
    rules: {
      "react-hooks/exhaustive-deps": "warn",
      // As upstream, whose code this mostly is.
      "@typescript-eslint/no-empty-object-type": "off",
      "@typescript-eslint/no-explicit-any": "off",
      "@typescript-eslint/no-namespace": "off",
      "@typescript-eslint/no-non-null-asserted-optional-chain": "off",
      "@typescript-eslint/no-require-imports": "off",
      "@typescript-eslint/no-unused-vars": "off",
      "@typescript-eslint/no-unused-expressions": "off",
      "prefer-const": "off",
      "no-case-declarations": "off",
      "no-control-regex": "off",
      "no-empty": "off",
      "no-useless-escape": "off",
    },
  },
  {
    // The files that are not upstream's.
    files: ["web/**", "app/**/smart-frame/**", "app/**/autoSaver.ts", "app/**/SmartHtmlEditor.tsx", "vite.config.ts"],
    rules: { "@typescript-eslint/no-unused-vars": ["error", { varsIgnorePattern: "^_", argsIgnorePattern: "^_" }], "react-hooks/rules-of-hooks": "error" },
  },
  {
    files: ["**/*.mjs", "app/**/runtime.js"],
    rules: { "@typescript-eslint/no-unused-vars": "off", "no-undef": "off" },
  },
);
