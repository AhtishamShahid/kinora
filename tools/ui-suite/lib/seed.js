// Global setup: one data directory with an administrator and the mock model provider
// configured. Every worker starts from a copy of it.
import fs from "node:fs";
import path from "node:path";
import { ADMIN, Api, startStack } from "./stack";
import { OPT } from "./options";

/** Provider settings; the mock's address differs per stack, so workers write it again. */
export const providerSettings = (mock, extra = {}) => ({
  LLM: "custom", CUSTOM_LLM_URL: `${mock}/v1`, CUSTOM_LLM_API_KEY: "x", CUSTOM_MODEL: "mock-model",
  DISABLE_IMAGE_GENERATION: false, IMAGE_PROVIDER: "pexels", PEXELS_API_KEY: "px-parity",
  WEB_GROUNDING: false, ...extra,
});

export default async function setup() {
  fs.rmSync(OPT.work, { recursive: true, force: true });
  fs.mkdirSync(OPT.work, { recursive: true });
  const work = path.join(OPT.work, "seeding");
  const stack = await startStack({ ...OPT, target: "ours", uiDir: "", seed: null, work });
  const api = new Api(stack.api);
  await api.post("/api/v1/auth/setup", ADMIN);
  await api.login();
  await api.call("PUT", "/api/v1/admin/provider-settings", providerSettings(stack.mock));
  await stack.stop();
  fs.renameSync(stack.data, OPT.seed);
  fs.rmSync(work, { recursive: true, force: true });
}
