"use client";

import { useEffect } from "react";
import { useTranslations } from "next-intl";

import { notify } from "@/components/ui/sonner";

const FIRST_CHECK = 2 * 60_000; // as upstream's desktop app
const AFTER_FAILURE = 60 * 60_000;
const NEXT_CHECK = 24 * 60 * 60_000;
const CLOSED = "presenton:update-notice-closed";

/** In the desktop app: says that there is a newer version, once per version and start of the app. */
export default function UpdateNotice() {
  const t = useTranslations("common");

  useEffect(() => {
    const newerVersion = window.electron?.newerVersion;
    if (!newerVersion) return;
    let timer = window.setTimeout(check, FIRST_CHECK);
    let stopped = false;

    async function check() {
      let next = NEXT_CHECK;
      try {
        const update = await newerVersion!();
        if (!stopped && update && sessionStorage.getItem(CLOSED) !== update.version) {
          const close = () => sessionStorage.setItem(CLOSED, update.version);
          notify.info(t("updateTitle", { version: update.version }), t("updateText"), {
            id: "update-available",
            duration: Infinity,
            position: "bottom-center", // as upstream's
            className: "template-v2-model-warning-toast update-notice-toast",
            onDismiss: close,
            action: {
              label: t("updateAction"),
              onClick: () => {
                close();
                window.open(update.url, "_blank", "noopener");
              },
            },
          });
        }
      } catch {
        next = AFTER_FAILURE;
      }
      if (!stopped) timer = window.setTimeout(check, next);
    }

    return () => {
      stopped = true;
      window.clearTimeout(timer);
    };
  }, [t]);

  return null;
}
