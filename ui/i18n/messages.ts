import type { AppLocale } from "./config";
import type en from "../messages/en.json";

export type Messages = typeof en;

/**
 * One file per language, loaded on demand. The build fills keys a translation lacks with the
 * English text (`completeMessages` in vite.config.ts), so partial translations need no second file.
 */
const CATALOGS: Record<AppLocale, () => Promise<{ default: unknown }>> = {
  en: () => import("../messages/en.json"),
  de: () => import("../messages/de.json"),
  ar: () => import("../messages/ar.json"),
};

export async function getMessages(locale: AppLocale): Promise<Messages> {
  return (await CATALOGS[locale]()).default as Messages;
}
